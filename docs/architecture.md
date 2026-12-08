# 포트노트 아키텍처 — 온체인 프로그램 (Anchor 0.30.1 / Solana)

> 대상 코드: `programs/portnote/src/lib.rs` (1,097줄, 명령 9개)
> 이 문서는 코드에 구현된 그대로를 설명합니다. 기획서 6장과 1:1 대응합니다.

## 1. 역할

| 역할 | 계정 필드 | 하는 일 |
|---|---|---|
| 발행인 (authority) | `Pool.authority` | 풀 생성, 채권 등록, 매입대금 지급, 정산 마감 |
| 검증기관 (keeper) | `Pool.keeper` | 만기 회수 보고 + 회수액 입금. **Squads 2-of-3 멀티시그 vault 주소를 지정**해 다자 확인을 강제 |
| 계좌관리기관 (KYC) | `Pool.kyc_authority` | 투자자 화이트리스트 등록(thaw)·해제(freeze) |
| 채권 매도인 (originator) | `Pool.originator` | 후순위 보유자. 매입대금과 후순위 몫을 수령 (1단계 은행 / 2단계 수출기업) |
| 수수료 수령자 | `Pool.fee_recipient` | 수수료 몫 수령 |
| 투자자 | `InvestorBook.investor` | 청약·인출 |

수익증권 mint 의 **mint authority 와 freeze authority 는 모두 Pool PDA** 입니다.
즉 발행·동결 권한이 사람 키가 아니라 프로그램(풀)에 있고, 그 키를 움직이는 조건은
아래 명령의 권한 검사입니다.

## 2. 계정

```
Pool (PDA: ["pool", pool_id_le_u64])
  authority, keeper, kyc_authority, originator, fee_recipient : Pubkey
  share_mint, settlement_mint, vault                          : Pubkey
  pool_id: u64, share_price: u64
  face_total, raise_cap, registered_face                      : u64
  receivable_count, settled_count                             : u32
  raised, shares_outstanding, collected                       : u64
  fee_bps, buffer_bps                                         : u16
  fees, to_senior, to_junior                                  : u64
  payout_per_share: u128        (조각당 지급액 × 1e9)
  redeemed_shares, paid_out                                   : u64
  status: PoolStatus, bump: u8, vault_bump: u8

Receivable (PDA: ["receivable", pool, rid[16]])
  pool, rid, face_amount, collected_amount, discount_bps, maturity_ts,
  document_hash[32], credit_support, status, bump

InvestorBook (PDA: ["book", pool, investor])   ← 감사 로그(지급 근거 아님)
  investor, pool, contributed, subscribed_shares, redeemed_shares, claimed, bump

vault (PDA: ["vault", pool], 토큰 계정, authority = Pool PDA)
```

- `share_mint` 는 **클라이언트가 미리 만든 Token-2022 mint** 입니다: decimals 0,
  발행량 0, mint/freeze authority = Pool PDA, `DefaultAccountState = Frozen` 확장.
  `create_pool` 이 이 조건을 모두 검사하고 하나라도 틀리면 풀을 만들지 않습니다.
- `settlement_mint` 는 원화 예치 토큰(일반 SPL Token, decimals ≤ 9)입니다.
- 정산 토큰과 수익증권은 **서로 다른 토큰 프로그램**을 쓰므로, 컨텍스트에
  `share_token_program`(Token-2022 고정) 과 `settlement_token_program`(Interface) 을 분리했습니다.

## 3. 상태 기계

```
Subscribing ──disburse──▶ Funded ──close_pool──▶ Closed
   │                        │
   ├ subscribe              ├ report_collection (채권별 1회)
   └ register_receivable    └ (전 채권 확정 후에만 close_pool)
                                                   └ redeem (투자자별, 잔고 전부 소각)
```

## 4. 명령별 동작과 검사

| 명령 | 선행 조건 | 핵심 검사 | 자금 이동 |
|---|---|---|---|
| `create_pool` | — | fee ≤ 2%, buffer ≤ 10%, face_total > 0, 0 < raise_cap ≤ face_total×(1−buffer), 정산 토큰 decimals ≤ 9, 수익증권 mint 형식 | 없음(vault PDA 생성) |
| `register_receivable` | Subscribing | face > 0, discount ≤ 100%, 만기 > 현재, 등록 액면 합계 ≤ face_total, 중복 rid 불가(PDA) | 없음 |
| `approve_investor` | 계정이 동결 상태 | `pool.kyc_authority` 서명 | 없음(thaw) |
| `revoke_investor` | 계정이 해제 상태 | `pool.kyc_authority` 서명 | 없음(freeze) |
| `subscribe` | Subscribing, 계정 해제 상태 | units = 납입액 ÷ 조각가 > 0, raised + 납입액 ≤ raise_cap | 투자자 → vault (조각 수 × 조각가만) |
| `disburse` | Subscribing, raised > 0, 등록 액면 == face_total | authority 서명 | vault → originator (전액) |
| `report_collection` | Funded, 채권 Pending | keeper 서명, 상태 ∈ {Paid, Defaulted}, Paid 면 입금액 > 0 | keeper → vault (회수액) |
| `close_pool` | Funded, 전 채권 확정, 조각 발행 > 0 | authority 서명 | vault → 수수료 수령자, vault → originator(후순위) |
| `redeem` | Closed, 계정 해제 상태 | 잔고 > 0 | vault → 투자자 (잔고 × 조각당 지급액) |

권한은 모두 **계정 제약(`has_one`)으로 검사**합니다. 서명자에 `has_one` 을 거는 대신
풀 계정에 `has_one = authority` 를 걸어, "이 풀의 발행인인가"를 검사합니다(초기 소스의
E0609 결함 수정 사항).

## 5. 청약 수량 계산

```
share_price = 1,000원 × 10^settlement_decimals
units       = floor(납입액 / share_price)
납입액       = units × share_price        ← 납입은 조각 수에 맞춰 내림
```

납입액을 조각가로 나누므로 **1,000원 내면 1조각**, 939,500원을 내면 939조각(939,000원)만
납입되고 500원은 투자자 계정에 남습니다. 0조각이면 `BelowOneShare` 로 거절합니다.
(초기 소스는 `units = krw × 1,000 / 1,000 = krw` 로 1,000원에 1,000조각을 발행했습니다.)

## 6. 워터폴 (close_pool)

```
수수료     fees          = min(등록액면 × fee_bps / 10,000, 회수액)
가용액     available     = 회수액 − fees
선순위액면 senior_face   = 등록액면 × (1 − buffer_bps / 10,000)
선순위지급 senior_due    = senior_face × raised / raise_cap       ← 납입률 반영
선순위 몫  to_senior     = min(available, senior_due)
후순위 몫  to_junior     = available − to_senior
조각당지급 payout_per_share = to_senior × 1e9 / shares_outstanding   (내림, u128)
```

- 수수료와 후순위 몫은 `close_pool` 에서 **즉시 이체**합니다.
- 선순위 몫은 vault 에 남아 투자자가 `redeem` 으로 가져갑니다.
- 조각당 지급액은 1e9 스케일 고정소수점이라 1원 미만 단위까지 보존되지만,
  지급 시 내림하므로 **1원 미만 잔여(dust)** 가 vault 에 남습니다.

## 7. KYC(화이트리스트) 설계

- mint 의 `DefaultAccountState = Frozen` → **새 토큰 계정은 자동 동결**. 별도 코드 없이
  "허가된 계정만 보유"가 기본값이 됩니다.
- `approve_investor` 가 Pool PDA(freeze authority) 서명으로 `thaw`, `revoke_investor` 가
  `freeze` 합니다.
- 청약·인출 모두 `investor_share.is_frozen()` 을 먼저 확인하므로, 동결 계정은 자금이
  들어오거나 나가지 않습니다.

## 8. 알려진 한계 (설계상 선택)

1. 정산 토큰이 Token-2022 **transfer-fee 확장**이면 장부와 실제 잔고가 어긋납니다(현재 미지원).
2. 조각당 지급액 내림으로 1원 미만 dust 가 남습니다.
3. KYC 재동결 계정은 **인출도 막힙니다**(의도된 정책, 규정 확정 후 조정).
4. `InvestorBook` 은 감사 로그로만 쓰고, 지급은 실제 토큰 잔고로 계산합니다(조각 이전 시에도 정합).
5. keeper 는 단일 주소입니다. 2-of-3 은 주소에 **Squads 멀티시그 vault** 를 지정해 만족시킵니다.
