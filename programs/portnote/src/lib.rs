//! PortNote — 부산 수출채권 수익증권 발행·정산 프로그램 (Solana / Anchor 0.30.1)
//!
//! 계정 구조
//!   Pool          : 채권 풀. 수익증권 mint(Token-2022), 정산 vault(PDA), 워터폴 결과
//!   Receivable    : 개별 수출채권(서류 해시·액면·만기·신용보강·회수 결과)
//!   InvestorBook  : 투자자별 납입·인출 누계(감사 로그, 지급 근거 아님)
//!
//! 수익증권 mint 는 클라이언트가 미리 만든다.
//!   - Token-2022, decimals 0
//!   - DefaultAccountState = Frozen 확장
//!   - mint authority = freeze authority = Pool PDA
//! create_pool 이 이 조건을 모두 검사하고, 조건이 틀리면 풀을 만들지 않는다.
//! 새 토큰 계정은 자동으로 동결 상태이며, KYC 권한자가 approve_investor 로 해제(thaw)한
//! 계정만 청약·보유·이전·인출할 수 있다.
//!
//! 워터폴(close_pool)
//!   회수액 → (1) 수수료(등록 액면 × fee_bps) → (2) 선순위(등록 액면 × (1 − buffer_bps), 납입 비율만큼)
//!          → (3) 나머지 전부 후순위(채권 매도인: 1단계 은행 / 2단계 수출기업)
//!
//! 금액 단위: 모든 금액은 정산 토큰의 최소 단위(base unit)다.
//!   1조각 납입가(share_price) = 1,000원 × 10^(정산 토큰 decimals)

use anchor_lang::prelude::*;
use anchor_lang::solana_program::program_option::COption;
use anchor_spl::token_2022::spl_token_2022::{
    extension::{
        default_account_state::DefaultAccountState, BaseStateWithExtensions, StateWithExtensions,
    },
    state::{AccountState, Mint as SplMint2022},
};
use anchor_spl::token_2022::Token2022;
use anchor_spl::token_interface::{
    self, Burn, FreezeAccount, Mint, MintTo, ThawAccount, TokenAccount, TokenInterface,
    TransferChecked,
};

// `anchor keys sync` 를 실행하면 target/deploy/portnote-keypair.json 의 주소로 자동 교체된다.
declare_id!("Fg6PaFpoGXkYsidMpWTK6W2BeZ7FEfcYkg476zPFsLnS");

pub const POOL_SEED: &[u8] = b"pool";
pub const VAULT_SEED: &[u8] = b"vault";
pub const RECEIVABLE_SEED: &[u8] = b"receivable";
pub const BOOK_SEED: &[u8] = b"book";

pub const BPS_DENOM: u64 = 10_000;
pub const MAX_FEE_BPS: u16 = 200; // 2%
pub const MAX_BUFFER_BPS: u16 = 1_000; // 10%
pub const PAR_VALUE_KRW: u64 = 1_000; // 1조각 = 1,000원
pub const MAX_SETTLEMENT_DECIMALS: u8 = 9;
pub const PAYOUT_SCALE: u128 = 1_000_000_000; // 조각당 지급액 고정소수점 배율(1e9)

#[program]
pub mod portnote {
    use super::*;

    /// 풀 생성(발행인 전용).
    /// 수익증권 mint 의 형식(Token-2022, decimals 0, 기본 동결, 권한 = Pool PDA)을 검사하고,
    /// 정산 토큰을 보관할 vault 를 Pool PDA 소유의 PDA 토큰 계정으로 새로 만든다.
    /// raise_cap 은 투자자 납입 한도이며 선순위 액면(face_total × (1 − buffer_bps))을 넘을 수 없다.
    pub fn create_pool(
        ctx: Context<CreatePool>,
        pool_id: u64,
        face_total: u64,
        raise_cap: u64,
        fee_bps: u16,
        buffer_bps: u16,
        roles: PoolRoles,
    ) -> Result<()> {
        require!(fee_bps <= MAX_FEE_BPS, PortNoteError::FeeTooHigh);
        require!(buffer_bps <= MAX_BUFFER_BPS, PortNoteError::BufferTooHigh);
        require!(face_total > 0, PortNoteError::InvalidAmount);

        let senior_face = mul_div(face_total, BPS_DENOM - buffer_bps as u64, BPS_DENOM)?;
        require!(
            raise_cap > 0 && raise_cap <= senior_face,
            PortNoteError::InvalidRaiseCap
        );

        let decimals = ctx.accounts.settlement_mint.decimals;
        require!(
            decimals <= MAX_SETTLEMENT_DECIMALS,
            PortNoteError::UnsupportedDecimals
        );
        let share_price = PAR_VALUE_KRW
            .checked_mul(10u64.pow(decimals as u32))
            .ok_or(error!(PortNoteError::MathOverflow))?;

        // 수익증권 mint 형식 검사
        let pool_key = ctx.accounts.pool.key();
        let share_mint = &ctx.accounts.share_mint;
        require!(share_mint.decimals == 0, PortNoteError::InvalidShareMint);
        require!(share_mint.supply == 0, PortNoteError::InvalidShareMint);
        require!(
            share_mint.mint_authority == COption::Some(pool_key),
            PortNoteError::InvalidShareMint
        );
        require!(
            share_mint.freeze_authority == COption::Some(pool_key),
            PortNoteError::InvalidShareMint
        );
        assert_default_frozen(&ctx.accounts.share_mint.to_account_info())?;

        let pool = &mut ctx.accounts.pool;
        pool.authority = ctx.accounts.authority.key();
        pool.keeper = roles.keeper;
        pool.kyc_authority = roles.kyc_authority;
        pool.originator = roles.originator;
        pool.fee_recipient = roles.fee_recipient;
        pool.share_mint = ctx.accounts.share_mint.key();
        pool.settlement_mint = ctx.accounts.settlement_mint.key();
        pool.vault = ctx.accounts.vault.key();
        pool.pool_id = pool_id;
        pool.share_price = share_price;
        pool.face_total = face_total;
        pool.raise_cap = raise_cap;
        pool.registered_face = 0;
        pool.receivable_count = 0;
        pool.settled_count = 0;
        pool.raised = 0;
        pool.shares_outstanding = 0;
        pool.collected = 0;
        pool.fee_bps = fee_bps;
        pool.buffer_bps = buffer_bps;
        pool.fees = 0;
        pool.to_senior = 0;
        pool.to_junior = 0;
        pool.payout_per_share = 0;
        pool.redeemed_shares = 0;
        pool.paid_out = 0;
        pool.status = PoolStatus::Subscribing;
        pool.bump = ctx.bumps.pool;
        pool.vault_bump = ctx.bumps.vault;
        Ok(())
    }

    /// 수출채권 등록(발행인 전용, 청약 단계에서만).
    /// 서류 원본은 오프체인(신탁 수탁자)에 있고, 온체인에는 해시만 남긴다.
    /// 등록 액면 합계는 face_total 을 넘을 수 없고, 만기는 현재 시각 이후여야 한다.
    pub fn register_receivable(
        ctx: Context<RegisterReceivable>,
        rid: [u8; 16],
        face_amount: u64,
        discount_bps: u16,
        maturity_ts: i64,
        document_hash: [u8; 32],
        credit_support: CreditSupport,
    ) -> Result<()> {
        require!(face_amount > 0, PortNoteError::InvalidAmount);
        require!(
            discount_bps as u64 <= BPS_DENOM,
            PortNoteError::InvalidDiscount
        );
        let now = Clock::get()?.unix_timestamp;
        require!(maturity_ts > now, PortNoteError::InvalidMaturity);

        let pool = &mut ctx.accounts.pool;
        require!(
            pool.status == PoolStatus::Subscribing,
            PortNoteError::NotSubscribing
        );

        let new_registered = pool
            .registered_face
            .checked_add(face_amount)
            .ok_or(error!(PortNoteError::MathOverflow))?;
        require!(new_registered <= pool.face_total, PortNoteError::PoolFull);
        pool.registered_face = new_registered;
        pool.receivable_count = pool
            .receivable_count
            .checked_add(1)
            .ok_or(error!(PortNoteError::MathOverflow))?;

        let rec = &mut ctx.accounts.receivable;
        rec.pool = pool.key();
        rec.rid = rid;
        rec.face_amount = face_amount;
        rec.collected_amount = 0;
        rec.discount_bps = discount_bps;
        rec.maturity_ts = maturity_ts;
        rec.document_hash = document_hash;
        rec.credit_support = credit_support;
        rec.status = ReceivableStatus::Pending;
        rec.bump = ctx.bumps.receivable;
        Ok(())
    }

    /// 투자자 화이트리스트 등록(KYC 권한자 전용).
    /// 기본 동결 상태인 투자자의 수익증권 계정을 Pool PDA(동결 권한자) 서명으로 해제한다.
    pub fn approve_investor(ctx: Context<KycAction>) -> Result<()> {
        require!(
            ctx.accounts.investor_share.is_frozen(),
            PortNoteError::AlreadyApproved
        );

        let pool_id = ctx.accounts.pool.pool_id.to_le_bytes();
        let bump = [ctx.accounts.pool.bump];
        let signer: &[&[&[u8]]] = &[&[POOL_SEED, &pool_id, &bump]];

        token_interface::thaw_account(CpiContext::new_with_signer(
            ctx.accounts.share_token_program.to_account_info(),
            ThawAccount {
                account: ctx.accounts.investor_share.to_account_info(),
                mint: ctx.accounts.share_mint.to_account_info(),
                authority: ctx.accounts.pool.to_account_info(),
            },
            signer,
        ))?;

        emit!(KycUpdated {
            pool: ctx.accounts.pool.key(),
            token_account: ctx.accounts.investor_share.key(),
            owner: ctx.accounts.investor_share.owner,
            approved: true,
        });
        Ok(())
    }

    /// 투자자 화이트리스트 해제(KYC 권한자 전용).
    /// 수익증권 계정을 다시 동결한다. 동결된 계정은 청약·이전·인출이 모두 막힌다.
    pub fn revoke_investor(ctx: Context<KycAction>) -> Result<()> {
        require!(
            !ctx.accounts.investor_share.is_frozen(),
            PortNoteError::AccountNotWhitelisted
        );
        let pool_id = ctx.accounts.pool.pool_id.to_le_bytes();
        let bump = [ctx.accounts.pool.bump];
        let signer: &[&[&[u8]]] = &[&[POOL_SEED, &pool_id, &bump]];

        token_interface::freeze_account(CpiContext::new_with_signer(
            ctx.accounts.share_token_program.to_account_info(),
            FreezeAccount {
                account: ctx.accounts.investor_share.to_account_info(),
                mint: ctx.accounts.share_mint.to_account_info(),
                authority: ctx.accounts.pool.to_account_info(),
            },
            signer,
        ))?;

        emit!(KycUpdated {
            pool: ctx.accounts.pool.key(),
            token_account: ctx.accounts.investor_share.key(),
            owner: ctx.accounts.investor_share.owner,
            approved: false,
        });
        Ok(())
    }

    /// 청약(투자자, 화이트리스트 계정만).
    /// krw_amount 를 1조각 납입가로 나눈 몫만큼 조각을 발행하고, 그 조각 수 × 납입가만 vault 로 옮긴다.
    /// 1조각 미만이면 실패하고, 누적 납입액이 raise_cap 을 넘으면 실패한다.
    pub fn subscribe(ctx: Context<Subscribe>, krw_amount: u64) -> Result<()> {
        require!(krw_amount > 0, PortNoteError::InvalidAmount);
        require!(
            ctx.accounts.pool.status == PoolStatus::Subscribing,
            PortNoteError::NotSubscribing
        );
        require!(
            !ctx.accounts.investor_share.is_frozen(),
            PortNoteError::AccountNotWhitelisted
        );

        let share_price = ctx.accounts.pool.share_price;
        let units = krw_amount / share_price;
        require!(units > 0, PortNoteError::BelowOneShare);
        let pay = units
            .checked_mul(share_price)
            .ok_or(error!(PortNoteError::MathOverflow))?;
        let new_raised = ctx
            .accounts
            .pool
            .raised
            .checked_add(pay)
            .ok_or(error!(PortNoteError::MathOverflow))?;
        require!(
            new_raised <= ctx.accounts.pool.raise_cap,
            PortNoteError::PoolFull
        );

        // 1) 납입: 투자자 → vault (정산 토큰 프로그램)
        token_interface::transfer_checked(
            CpiContext::new(
                ctx.accounts.settlement_token_program.to_account_info(),
                TransferChecked {
                    from: ctx.accounts.investor_token.to_account_info(),
                    mint: ctx.accounts.settlement_mint.to_account_info(),
                    to: ctx.accounts.vault.to_account_info(),
                    authority: ctx.accounts.investor.to_account_info(),
                },
            ),
            pay,
            ctx.accounts.settlement_mint.decimals,
        )?;

        // 2) 발행: Pool PDA(mint authority) 서명으로 수익증권 mint (Token-2022)
        let pool_id = ctx.accounts.pool.pool_id.to_le_bytes();
        let bump = [ctx.accounts.pool.bump];
        let signer: &[&[&[u8]]] = &[&[POOL_SEED, &pool_id, &bump]];
        token_interface::mint_to(
            CpiContext::new_with_signer(
                ctx.accounts.share_token_program.to_account_info(),
                MintTo {
                    mint: ctx.accounts.share_mint.to_account_info(),
                    to: ctx.accounts.investor_share.to_account_info(),
                    authority: ctx.accounts.pool.to_account_info(),
                },
                signer,
            ),
            units,
        )?;

        let pool_key = ctx.accounts.pool.key();
        let pool = &mut ctx.accounts.pool;
        pool.raised = new_raised;
        pool.shares_outstanding = pool
            .shares_outstanding
            .checked_add(units)
            .ok_or(error!(PortNoteError::MathOverflow))?;

        let book = &mut ctx.accounts.investor_book;
        if book.investor == Pubkey::default() {
            book.investor = ctx.accounts.investor.key();
            book.pool = pool_key;
            book.bump = ctx.bumps.investor_book;
        }
        book.contributed = book
            .contributed
            .checked_add(pay)
            .ok_or(error!(PortNoteError::MathOverflow))?;
        book.subscribed_shares = book
            .subscribed_shares
            .checked_add(units)
            .ok_or(error!(PortNoteError::MathOverflow))?;

        emit!(Subscribed {
            pool: pool_key,
            investor: ctx.accounts.investor.key(),
            paid: pay,
            shares: units,
        });
        Ok(())
    }

    /// 청약 마감 및 매입대금 지급(발행인 전용).
    /// 채권 등록이 face_total 까지 끝난 뒤에만 가능하다.
    /// vault 의 납입금 전액을 채권 매도인(originator) 계정으로 보내고 풀을 Funded 로 바꾼다.
    pub fn disburse(ctx: Context<Disburse>) -> Result<()> {
        let pool = &ctx.accounts.pool;
        require!(
            pool.status == PoolStatus::Subscribing,
            PortNoteError::NotSubscribing
        );
        require!(pool.raised > 0, PortNoteError::NothingRaised);
        require!(
            pool.registered_face == pool.face_total,
            PortNoteError::PoolNotFullyRegistered
        );
        let amount = pool.raised;
        let pool_id = pool.pool_id.to_le_bytes();
        let bump = [pool.bump];
        let signer: &[&[&[u8]]] = &[&[POOL_SEED, &pool_id, &bump]];
        token_interface::transfer_checked(
            CpiContext::new_with_signer(
                ctx.accounts.settlement_token_program.to_account_info(),
                TransferChecked {
                    from: ctx.accounts.vault.to_account_info(),
                    mint: ctx.accounts.settlement_mint.to_account_info(),
                    to: ctx.accounts.originator_token.to_account_info(),
                    authority: ctx.accounts.pool.to_account_info(),
                },
                signer,
            ),
            amount,
            ctx.accounts.settlement_mint.decimals,
        )?;

        let pool_key = ctx.accounts.pool.key();
        ctx.accounts.pool.status = PoolStatus::Funded;
        emit!(Disbursed {
            pool: pool_key,
            originator: ctx.accounts.pool.originator,
            amount,
        });
        Ok(())
    }

    /// 만기 회수 보고(검증기관 keeper 전용, Funded 단계).
    /// keeper 계정에서 회수액을 vault 로 실제 입금하고 채권 상태를 Paid/Defaulted 로 확정한다.
    /// 이미 확정된 채권은 다시 보고할 수 없다.
    /// keeper 주소에 Squads 멀티시그 vault 를 지정하면 기획서의 2-of-3 서명이 그대로 적용된다.
    pub fn report_collection(
        ctx: Context<ReportCollection>,
        collected_amount: u64,
        status: ReceivableStatus,
    ) -> Result<()> {
        require!(
            ctx.accounts.pool.status == PoolStatus::Funded,
            PortNoteError::NotFunded
        );
        require!(
            ctx.accounts.receivable.status == ReceivableStatus::Pending,
            PortNoteError::AlreadySettled
        );
        require!(
            status == ReceivableStatus::Paid || status == ReceivableStatus::Defaulted,
            PortNoteError::InvalidStatus
        );
        if status == ReceivableStatus::Paid {
            require!(collected_amount > 0, PortNoteError::InvalidAmount);
        }
        if collected_amount > 0 {
            token_interface::transfer_checked(
                CpiContext::new(
                    ctx.accounts.settlement_token_program.to_account_info(),
                    TransferChecked {
                        from: ctx.accounts.keeper_token.to_account_info(),
                        mint: ctx.accounts.settlement_mint.to_account_info(),
                        to: ctx.accounts.vault.to_account_info(),
                        authority: ctx.accounts.keeper.to_account_info(),
                    },
                ),
                collected_amount,
                ctx.accounts.settlement_mint.decimals,
            )?;
        }

        let rec = &mut ctx.accounts.receivable;
        rec.collected_amount = collected_amount;
        rec.status = status;
        let pool = &mut ctx.accounts.pool;
        pool.collected = pool
            .collected
            .checked_add(collected_amount)
            .ok_or(error!(PortNoteError::MathOverflow))?;
        pool.settled_count = pool
            .settled_count
            .checked_add(1)
            .ok_or(error!(PortNoteError::MathOverflow))?;

        emit!(CollectionReported {
            pool: pool.key(),
            receivable: rec.key(),
            collected_amount,
            status,
        });
        Ok(())
    }

    /// 정산 마감(발행인 전용).
    /// 등록된 모든 채권이 Paid/Defaulted 로 확정된 뒤에만 가능하다.
    /// 워터폴(수수료 → 선순위 → 후순위)을 계산해 조각당 지급액을 확정하고,
    /// 수수료는 fee_recipient 계정으로, 후순위 몫은 originator 계정으로 즉시 보낸다.
    /// 선순위 몫은 vault 에 남아 redeem 으로 지급된다.
    pub fn close_pool(ctx: Context<ClosePool>) -> Result<()> {
        let pool = &ctx.accounts.pool;
        require!(pool.status != PoolStatus::Closed, PortNoteError::PoolClosed);
        require!(pool.status == PoolStatus::Funded, PortNoteError::NotFunded);
        require!(
            pool.receivable_count > 0 && pool.settled_count == pool.receivable_count,
            PortNoteError::ReceivablesPending
        );
        require!(pool.shares_outstanding > 0, PortNoteError::NoShares);

        // (1) 수수료: 등록 액면 × fee_bps, 회수액을 넘지 않음
        let fees =
            mul_div(pool.registered_face, pool.fee_bps as u64, BPS_DENOM)?.min(pool.collected);
        let available = pool.collected - fees;
        // (2) 선순위: 등록 액면 × (1 − buffer_bps) 를 납입 비율(raised / raise_cap)만큼
        let senior_face = mul_div(
            pool.registered_face,
            BPS_DENOM - pool.buffer_bps as u64,
            BPS_DENOM,
        )?;
        let senior_due = mul_div(senior_face, pool.raised, pool.raise_cap)?;
        let to_senior = available.min(senior_due);
        // (3) 후순위: 나머지 전부
        let to_junior = available - to_senior;
        let payout_per_share = (to_senior as u128)
            .checked_mul(PAYOUT_SCALE)
            .ok_or(error!(PortNoteError::MathOverflow))?
            / pool.shares_outstanding as u128;

        let pool_id = pool.pool_id.to_le_bytes();
        let bump = [pool.bump];
        let signer: &[&[&[u8]]] = &[&[POOL_SEED, &pool_id, &bump]];
        let decimals = ctx.accounts.settlement_mint.decimals;
        if fees > 0 {
            token_interface::transfer_checked(
                CpiContext::new_with_signer(
                    ctx.accounts.settlement_token_program.to_account_info(),
                    TransferChecked {
                        from: ctx.accounts.vault.to_account_info(),
                        mint: ctx.accounts.settlement_mint.to_account_info(),
                        to: ctx.accounts.fee_token.to_account_info(),
                        authority: ctx.accounts.pool.to_account_info(),
                    },
                    signer,
                ),
                fees,
                decimals,
            )?;
        }
        if to_junior > 0 {
            token_interface::transfer_checked(
                CpiContext::new_with_signer(
                    ctx.accounts.settlement_token_program.to_account_info(),
                    TransferChecked {
                        from: ctx.accounts.vault.to_account_info(),
                        mint: ctx.accounts.settlement_mint.to_account_info(),
                        to: ctx.accounts.originator_token.to_account_info(),
                        authority: ctx.accounts.pool.to_account_info(),
                    },
                    signer,
                ),
                to_junior,
                decimals,
            )?;
        }

        let pool = &mut ctx.accounts.pool;
        pool.fees = fees;
        pool.to_senior = to_senior;
        pool.to_junior = to_junior;
        pool.payout_per_share = payout_per_share;
        pool.status = PoolStatus::Closed;

        emit!(PoolClosed {
            pool: pool.key(),
            collected: pool.collected,
            fees,
            to_senior,
            to_junior,
            payout_per_share,
        });
        Ok(())
    }

    /// 투자자 인출(Closed 단계, 화이트리스트 계정만).
    /// 투자자 수익증권 계정의 잔고 전부를 소각하고 잔고 × 조각당 지급액을 vault 에서 지급한다.
    /// 지급 근거는 InvestorBook 이 아니라 실제 토큰 잔고이므로, 이전받은 조각도 인출할 수 있다.
    pub fn redeem(ctx: Context<Redeem>) -> Result<()> {
        require!(
            ctx.accounts.pool.status == PoolStatus::Closed,
            PortNoteError::PoolNotClosed
        );
        require!(
            !ctx.accounts.investor_share.is_frozen(),
            PortNoteError::AccountNotWhitelisted
        );
        let shares = ctx.accounts.investor_share.amount;
        require!(shares > 0, PortNoteError::NoShares);
        let payout = u64::try_from(
            (shares as u128)
                .checked_mul(ctx.accounts.pool.payout_per_share)
                .ok_or(error!(PortNoteError::MathOverflow))?
                / PAYOUT_SCALE,
        )
        .map_err(|_| error!(PortNoteError::MathOverflow))?;

        // 1) 소각: 투자자 서명 (Token-2022)
        token_interface::burn(
            CpiContext::new(
                ctx.accounts.share_token_program.to_account_info(),
                Burn {
                    mint: ctx.accounts.share_mint.to_account_info(),
                    from: ctx.accounts.investor_share.to_account_info(),
                    authority: ctx.accounts.investor.to_account_info(),
                },
            ),
            shares,
        )?;

        // 2) 지급: vault → 투자자, Pool PDA 서명 (정산 토큰 프로그램)
        if payout > 0 {
            let pool_id = ctx.accounts.pool.pool_id.to_le_bytes();
            let bump = [ctx.accounts.pool.bump];
            let signer: &[&[&[u8]]] = &[&[POOL_SEED, &pool_id, &bump]];
            token_interface::transfer_checked(
                CpiContext::new_with_signer(
                    ctx.accounts.settlement_token_program.to_account_info(),
                    TransferChecked {
                        from: ctx.accounts.vault.to_account_info(),
                        mint: ctx.accounts.settlement_mint.to_account_info(),
                        to: ctx.accounts.investor_token.to_account_info(),
                        authority: ctx.accounts.pool.to_account_info(),
                    },
                    signer,
                ),
                payout,
                ctx.accounts.settlement_mint.decimals,
            )?;
        }

        let pool_key = ctx.accounts.pool.key();
        let pool = &mut ctx.accounts.pool;
        pool.redeemed_shares = pool
            .redeemed_shares
            .checked_add(shares)
            .ok_or(error!(PortNoteError::MathOverflow))?;
        pool.paid_out = pool
            .paid_out
            .checked_add(payout)
            .ok_or(error!(PortNoteError::MathOverflow))?;

        let book = &mut ctx.accounts.investor_book;
        if book.investor == Pubkey::default() {
            book.investor = ctx.accounts.investor.key();
            book.pool = pool_key;
            book.bump = ctx.bumps.investor_book;
        }
        book.redeemed_shares = book
            .redeemed_shares
            .checked_add(shares)
            .ok_or(error!(PortNoteError::MathOverflow))?;
        book.claimed = book
            .claimed
            .checked_add(payout)
            .ok_or(error!(PortNoteError::MathOverflow))?;

        emit!(Redeemed {
            pool: pool_key,
            investor: ctx.accounts.investor.key(),
            shares,
            payout,
        });
        Ok(())
    }
}

// ───────────────────────────── 보조 함수 ─────────────────────────────

/// a × b / c 를 u128 로 계산하고 u64 로 되돌린다(내림).
fn mul_div(a: u64, b: u64, c: u64) -> Result<u64> {
    require!(c > 0, PortNoteError::MathOverflow);
    let v = (a as u128)
        .checked_mul(b as u128)
        .ok_or(error!(PortNoteError::MathOverflow))?
        / c as u128;
    u64::try_from(v).map_err(|_| error!(PortNoteError::MathOverflow))
}

/// 수익증권 mint 에 DefaultAccountState = Frozen 확장이 있는지 검사한다.
fn assert_default_frozen(mint_info: &AccountInfo) -> Result<()> {
    let data = mint_info.try_borrow_data()?;
    let state = StateWithExtensions::<SplMint2022>::unpack(&data)
        .map_err(|_| error!(PortNoteError::InvalidShareMint))?;
    let ext = state
        .get_extension::<DefaultAccountState>()
        .map_err(|_| error!(PortNoteError::ShareMintNotFrozenByDefault))?;
    require!(
        ext.state == AccountState::Frozen as u8,
        PortNoteError::ShareMintNotFrozenByDefault
    );
    Ok(())
}

// ───────────────────────────── 계정 정의 ─────────────────────────────

/// 풀 역할 키 묶음(create_pool 인자).
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug)]
pub struct PoolRoles {
    /// 회수 보고 권한(검증기관). Squads 멀티시그 vault 주소 권장.
    pub keeper: Pubkey,
    /// 계좌관리기관 KYC 권한(화이트리스트 등록·해제).
    pub kyc_authority: Pubkey,
    /// 채권 매도인 = 후순위 보유자(1단계 은행 / 2단계 수출기업).
    pub originator: Pubkey,
    /// 수수료 수령자(플랫폼·신탁·계좌관리 몫을 받는 계정 소유자).
    pub fee_recipient: Pubkey,
}

#[account]
#[derive(InitSpace)]
pub struct Pool {
    pub authority: Pubkey,
    pub keeper: Pubkey,
    pub kyc_authority: Pubkey,
    pub originator: Pubkey,
    pub fee_recipient: Pubkey,
    pub share_mint: Pubkey,
    pub settlement_mint: Pubkey,
    pub vault: Pubkey,
    pub pool_id: u64,
    pub share_price: u64,
    pub face_total: u64,
    pub raise_cap: u64,
    pub registered_face: u64,
    pub receivable_count: u32,
    pub settled_count: u32,
    pub raised: u64,
    pub shares_outstanding: u64,
    pub collected: u64,
    pub fee_bps: u16,
    pub buffer_bps: u16,
    pub fees: u64,
    pub to_senior: u64,
    pub to_junior: u64,
    pub payout_per_share: u128,
    pub redeemed_shares: u64,
    pub paid_out: u64,
    pub status: PoolStatus,
    pub bump: u8,
    pub vault_bump: u8,
}

#[account]
#[derive(InitSpace)]
pub struct Receivable {
    pub pool: Pubkey,
    pub rid: [u8; 16],
    pub face_amount: u64,
    pub collected_amount: u64,
    pub discount_bps: u16,
    pub maturity_ts: i64,
    pub document_hash: [u8; 32],
    pub credit_support: CreditSupport,
    pub status: ReceivableStatus,
    pub bump: u8,
}

#[account]
#[derive(InitSpace)]
pub struct InvestorBook {
    pub investor: Pubkey,
    pub pool: Pubkey,
    pub contributed: u64,
    pub subscribed_shares: u64,
    pub redeemed_shares: u64,
    pub claimed: u64,
    pub bump: u8,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, InitSpace, Debug)]
pub enum PoolStatus {
    Subscribing,
    Funded,
    Closed,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, InitSpace, Debug)]
pub enum CreditSupport {
    KSure,          // 한국무역보험공사 단기수출보험(포페이팅)
    LetterOfCredit, // L/C 개설은행 인수통보
    Unsecured,      // 무보증
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, InitSpace, Debug)]
pub enum ReceivableStatus {
    Pending,
    Paid,
    Defaulted,
}

// ───────────────────────────── 컨텍스트 ─────────────────────────────

#[derive(Accounts)]
#[instruction(pool_id: u64)]
pub struct CreatePool<'info> {
    #[account(mut)]
    pub authority: Signer<'info>,
    #[account(
        init,
        payer = authority,
        space = 8 + Pool::INIT_SPACE,
        seeds = [POOL_SEED, pool_id.to_le_bytes().as_ref()],
        bump
    )]
    pub pool: Box<Account<'info, Pool>>,
    #[account(mint::token_program = share_token_program)]
    pub share_mint: Box<InterfaceAccount<'info, Mint>>,
    #[account(mint::token_program = settlement_token_program)]
    pub settlement_mint: Box<InterfaceAccount<'info, Mint>>,
    #[account(
        init,
        payer = authority,
        seeds = [VAULT_SEED, pool.key().as_ref()],
        bump,
        token::mint = settlement_mint,
        token::authority = pool,
        token::token_program = settlement_token_program
    )]
    pub vault: Box<InterfaceAccount<'info, TokenAccount>>,
    pub share_token_program: Program<'info, Token2022>,
    pub settlement_token_program: Interface<'info, TokenInterface>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
#[instruction(rid: [u8; 16])]
pub struct RegisterReceivable<'info> {
    #[account(mut)]
    pub authority: Signer<'info>,
    #[account(mut, has_one = authority @ PortNoteError::Unauthorized)]
    pub pool: Box<Account<'info, Pool>>,
    #[account(
        init,
        payer = authority,
        space = 8 + Receivable::INIT_SPACE,
        seeds = [RECEIVABLE_SEED, pool.key().as_ref(), rid.as_ref()],
        bump
    )]
    pub receivable: Box<Account<'info, Receivable>>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct KycAction<'info> {
    pub kyc_authority: Signer<'info>,
    #[account(
        has_one = kyc_authority @ PortNoteError::Unauthorized,
        has_one = share_mint
    )]
    pub pool: Box<Account<'info, Pool>>,
    pub share_mint: Box<InterfaceAccount<'info, Mint>>,
    #[account(
        mut,
        token::mint = share_mint,
        token::token_program = share_token_program
    )]
    pub investor_share: Box<InterfaceAccount<'info, TokenAccount>>,
    pub share_token_program: Program<'info, Token2022>,
}

#[derive(Accounts)]
pub struct Subscribe<'info> {
    #[account(mut)]
    pub investor: Signer<'info>,
    #[account(
        mut,
        has_one = share_mint,
        has_one = settlement_mint,
        has_one = vault
    )]
    pub pool: Box<Account<'info, Pool>>,
    #[account(
        init_if_needed,
        payer = investor,
        space = 8 + InvestorBook::INIT_SPACE,
        seeds = [BOOK_SEED, pool.key().as_ref(), investor.key().as_ref()],
        bump
    )]
    pub investor_book: Box<Account<'info, InvestorBook>>,
    #[account(mut)]
    pub share_mint: Box<InterfaceAccount<'info, Mint>>,
    pub settlement_mint: Box<InterfaceAccount<'info, Mint>>,
    #[account(
        mut,
        token::mint = settlement_mint,
        token::authority = investor,
        token::token_program = settlement_token_program
    )]
    pub investor_token: Box<InterfaceAccount<'info, TokenAccount>>,
    #[account(
        mut,
        token::mint = share_mint,
        token::authority = investor,
        token::token_program = share_token_program
    )]
    pub investor_share: Box<InterfaceAccount<'info, TokenAccount>>,
    #[account(mut)]
    pub vault: Box<InterfaceAccount<'info, TokenAccount>>,
    pub share_token_program: Program<'info, Token2022>,
    pub settlement_token_program: Interface<'info, TokenInterface>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct Disburse<'info> {
    pub authority: Signer<'info>,
    #[account(
        mut,
        has_one = authority @ PortNoteError::Unauthorized,
        has_one = settlement_mint,
        has_one = vault
    )]
    pub pool: Box<Account<'info, Pool>>,
    pub settlement_mint: Box<InterfaceAccount<'info, Mint>>,
    #[account(mut)]
    pub vault: Box<InterfaceAccount<'info, TokenAccount>>,
    #[account(
        mut,
        token::mint = settlement_mint,
        token::authority = pool.originator,
        token::token_program = settlement_token_program
    )]
    pub originator_token: Box<InterfaceAccount<'info, TokenAccount>>,
    pub settlement_token_program: Interface<'info, TokenInterface>,
}

#[derive(Accounts)]
pub struct ReportCollection<'info> {
    #[account(
        mut,
        has_one = keeper @ PortNoteError::Unauthorized,
        has_one = settlement_mint,
        has_one = vault
    )]
    pub pool: Box<Account<'info, Pool>>,
    pub keeper: Signer<'info>,
    #[account(
        mut,
        has_one = pool,
        seeds = [RECEIVABLE_SEED, pool.key().as_ref(), receivable.rid.as_ref()],
        bump = receivable.bump
    )]
    pub receivable: Box<Account<'info, Receivable>>,
    pub settlement_mint: Box<InterfaceAccount<'info, Mint>>,
    #[account(
        mut,
        token::mint = settlement_mint,
        token::authority = keeper,
        token::token_program = settlement_token_program
    )]
    pub keeper_token: Box<InterfaceAccount<'info, TokenAccount>>,
    #[account(mut)]
    pub vault: Box<InterfaceAccount<'info, TokenAccount>>,
    pub settlement_token_program: Interface<'info, TokenInterface>,
}

#[derive(Accounts)]
pub struct ClosePool<'info> {
    pub authority: Signer<'info>,
    #[account(
        mut,
        has_one = authority @ PortNoteError::Unauthorized,
        has_one = settlement_mint,
        has_one = vault
    )]
    pub pool: Box<Account<'info, Pool>>,
    pub settlement_mint: Box<InterfaceAccount<'info, Mint>>,
    #[account(mut)]
    pub vault: Box<InterfaceAccount<'info, TokenAccount>>,
    #[account(
        mut,
        token::mint = settlement_mint,
        token::authority = pool.fee_recipient,
        token::token_program = settlement_token_program
    )]
    pub fee_token: Box<InterfaceAccount<'info, TokenAccount>>,
    #[account(
        mut,
        token::mint = settlement_mint,
        token::authority = pool.originator,
        token::token_program = settlement_token_program
    )]
    pub originator_token: Box<InterfaceAccount<'info, TokenAccount>>,
    pub settlement_token_program: Interface<'info, TokenInterface>,
}

#[derive(Accounts)]
pub struct Redeem<'info> {
    #[account(mut)]
    pub investor: Signer<'info>,
    #[account(
        mut,
        has_one = share_mint,
        has_one = settlement_mint,
        has_one = vault
    )]
    pub pool: Box<Account<'info, Pool>>,
    #[account(
        init_if_needed,
        payer = investor,
        space = 8 + InvestorBook::INIT_SPACE,
        seeds = [BOOK_SEED, pool.key().as_ref(), investor.key().as_ref()],
        bump
    )]
    pub investor_book: Box<Account<'info, InvestorBook>>,
    #[account(mut)]
    pub share_mint: Box<InterfaceAccount<'info, Mint>>,
    pub settlement_mint: Box<InterfaceAccount<'info, Mint>>,
    #[account(
        mut,
        token::mint = share_mint,
        token::authority = investor,
        token::token_program = share_token_program
    )]
    pub investor_share: Box<InterfaceAccount<'info, TokenAccount>>,
    #[account(
        mut,
        token::mint = settlement_mint,
        token::authority = investor,
        token::token_program = settlement_token_program
    )]
    pub investor_token: Box<InterfaceAccount<'info, TokenAccount>>,
    #[account(mut)]
    pub vault: Box<InterfaceAccount<'info, TokenAccount>>,
    pub share_token_program: Program<'info, Token2022>,
    pub settlement_token_program: Interface<'info, TokenInterface>,
    pub system_program: Program<'info, System>,
}

// ───────────────────────────── 이벤트/에러 ─────────────────────────────

#[event]
pub struct KycUpdated {
    pub pool: Pubkey,
    pub token_account: Pubkey,
    pub owner: Pubkey,
    pub approved: bool,
}

#[event]
pub struct Subscribed {
    pub pool: Pubkey,
    pub investor: Pubkey,
    pub paid: u64,
    pub shares: u64,
}

#[event]
pub struct Disbursed {
    pub pool: Pubkey,
    pub originator: Pubkey,
    pub amount: u64,
}

#[event]
pub struct CollectionReported {
    pub pool: Pubkey,
    pub receivable: Pubkey,
    pub collected_amount: u64,
    pub status: ReceivableStatus,
}

#[event]
pub struct PoolClosed {
    pub pool: Pubkey,
    pub collected: u64,
    pub fees: u64,
    pub to_senior: u64,
    pub to_junior: u64,
    pub payout_per_share: u128,
}

#[event]
pub struct Redeemed {
    pub pool: Pubkey,
    pub investor: Pubkey,
    pub shares: u64,
    pub payout: u64,
}

#[error_code]
pub enum PortNoteError {
    #[msg("수수료가 상한(2%)을 넘습니다")]
    FeeTooHigh,
    #[msg("후순위 비율이 상한(10%)을 넘습니다")]
    BufferTooHigh,
    #[msg("금액이 올바르지 않습니다")]
    InvalidAmount,
    #[msg("풀 한도를 초과했습니다")]
    PoolFull,
    #[msg("이미 정산된 채권입니다")]
    AlreadySettled,
    #[msg("상태 값이 올바르지 않습니다")]
    InvalidStatus,
    #[msg("풀이 마감되었습니다")]
    PoolClosed,
    #[msg("풀이 아직 마감되지 않았습니다")]
    PoolNotClosed,
    #[msg("보유 조각이 없습니다")]
    NoShares,
    #[msg("1조각 미만입니다")]
    BelowOneShare,
    #[msg("계산 오버플로")]
    MathOverflow,
    #[msg("권한이 없습니다")]
    Unauthorized,
    #[msg(
        "수익증권 mint 형식이 올바르지 않습니다(Token-2022, decimals 0, 권한 = Pool PDA, 발행량 0)"
    )]
    InvalidShareMint,
    #[msg("수익증권 mint 에 DefaultAccountState=Frozen 확장이 없습니다")]
    ShareMintNotFrozenByDefault,
    #[msg("납입 한도는 0보다 크고 선순위 액면 이하여야 합니다")]
    InvalidRaiseCap,
    #[msg("정산 토큰 decimals 가 너무 큽니다")]
    UnsupportedDecimals,
    #[msg("만기가 현재 시각보다 이릅니다")]
    InvalidMaturity,
    #[msg("할인율이 올바르지 않습니다")]
    InvalidDiscount,
    #[msg("청약 단계가 아닙니다")]
    NotSubscribing,
    #[msg("매입대금 지급(Funded) 단계가 아닙니다")]
    NotFunded,
    #[msg("채권 등록이 풀 액면에 도달하지 않았습니다")]
    PoolNotFullyRegistered,
    #[msg("미정산 채권이 남아 있습니다")]
    ReceivablesPending,
    #[msg("화이트리스트(KYC) 미등록 계정입니다")]
    AccountNotWhitelisted,
    #[msg("이미 화이트리스트에 등록된 계정입니다")]
    AlreadyApproved,
    #[msg("납입액이 없습니다")]
    NothingRaised,
}
