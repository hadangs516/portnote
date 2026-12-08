import * as anchor from "@coral-xyz/anchor";
import { BN, Program } from "@coral-xyz/anchor";
import {
  Keypair,
  PublicKey,
  SystemProgram,
  Transaction,
  sendAndConfirmTransaction,
  LAMPORTS_PER_SOL,
} from "@solana/web3.js";
import {
  AccountState,
  ExtensionType,
  TOKEN_2022_PROGRAM_ID,
  TOKEN_PROGRAM_ID,
  createAssociatedTokenAccount,
  createInitializeDefaultAccountStateInstruction,
  createInitializeMintInstruction,
  createMint,
  getAccount,
  getMintLen,
  getOrCreateAssociatedTokenAccount,
  mintTo,
} from "@solana/spl-token";
import { createHash } from "crypto";
import { assert } from "chai";
import { Portnote } from "../target/types/portnote";

// ─── 시나리오 상수 (정산 토큰 decimals 0 → 1 base unit = 1원) ───
const FACE_TOTAL = 1_000_000; // 채권 액면 합계 100만 원
const RAISE_CAP = 939_000; // 투자자 납입 한도(선순위 액면 95만 원의 93.9%)
const FEE_BPS = 35; // 0.35%
const BUFFER_BPS = 500; // 후순위 5%
const SHARE_PRICE = 1_000; // 1조각 = 1,000원
const PAYOUT_SCALE = new BN(1_000_000_000);

describe("portnote", () => {
  const provider = anchor.AnchorProvider.env();
  anchor.setProvider(provider);
  const program = anchor.workspace.Portnote as Program<Portnote>;
  const connection = provider.connection;
  const payer = (provider.wallet as anchor.Wallet).payer;

  // 역할 키
  const keeper = Keypair.generate();
  const kyc = Keypair.generate();
  const originator = Keypair.generate(); // 채권 매도인 = 후순위 보유자
  const feeRecipient = Keypair.generate();
  const investorA = Keypair.generate(); // KYC 완료
  const investorB = Keypair.generate(); // KYC 미완료(동결 유지)
  const attacker = Keypair.generate();
  const shareMint = Keypair.generate();

  const poolId = new BN(1);
  const [poolPda] = PublicKey.findProgramAddressSync(
    [Buffer.from("pool"), poolId.toArrayLike(Buffer, "le", 8)],
    program.programId
  );
  const [vaultPda] = PublicKey.findProgramAddressSync(
    [Buffer.from("vault"), poolPda.toBuffer()],
    program.programId
  );
  const bookPda = (owner: PublicKey) =>
    PublicKey.findProgramAddressSync(
      [Buffer.from("book"), poolPda.toBuffer(), owner.toBuffer()],
      program.programId
    )[0];
  const rid = (n: number) => {
    const b = Buffer.alloc(16);
    b.writeUInt32LE(n, 0);
    return b;
  };
  const receivablePda = (r: Buffer) =>
    PublicKey.findProgramAddressSync(
      [Buffer.from("receivable"), poolPda.toBuffer(), r],
      program.programId
    )[0];

  let settlementMint: PublicKey;
  let aToken: PublicKey, bToken: PublicKey, keeperToken: PublicKey;
  let attackerToken: PublicKey, originatorToken: PublicKey, feeToken: PublicKey;
  let aShare: PublicKey, bShare: PublicKey;

  const balance = async (ata: PublicKey, programId = TOKEN_PROGRAM_ID) =>
    Number((await getAccount(connection, ata, undefined, programId)).amount);

  /** 실패를 기대하는 호출: Anchor 오류 코드(또는 로그 문자열)가 일치해야 통과 */
  async function expectError(p: Promise<unknown>, code: string) {
    let err: any = null;
    try {
      await p;
    } catch (e) {
      err = e;
    }
    if (!err) assert.fail(`${code} 오류를 기대했지만 트랜잭션이 성공했습니다`);
    const anchorCode = err?.error?.errorCode?.code;
    if (anchorCode) {
      assert.equal(anchorCode, code);
      return;
    }
    const logs = (err?.logs ?? []).join("\n");
    assert.include(`${err}\n${logs}`, code);
  }

  const subscribe = (inv: Keypair, amount: number, token: PublicKey, share: PublicKey) =>
    program.methods
      .subscribe(new BN(amount))
      .accountsPartial({
        investor: inv.publicKey,
        pool: poolPda,
        investorBook: bookPda(inv.publicKey),
        shareMint: shareMint.publicKey,
        settlementMint,
        investorToken: token,
        investorShare: share,
        vault: vaultPda,
        shareTokenProgram: TOKEN_2022_PROGRAM_ID,
        settlementTokenProgram: TOKEN_PROGRAM_ID,
        systemProgram: SystemProgram.programId,
      })
      .signers([inv])
      .rpc();

  const report = (signer: Keypair, from: PublicKey, r: Buffer, amount: number) =>
    program.methods
      .reportCollection(new BN(amount), { paid: {} })
      .accountsPartial({
        pool: poolPda,
        keeper: signer.publicKey,
        receivable: receivablePda(r),
        settlementMint,
        keeperToken: from,
        vault: vaultPda,
        settlementTokenProgram: TOKEN_PROGRAM_ID,
      })
      .signers([signer])
      .rpc();

  before(async () => {
    // SOL: 투자자는 InvestorBook 렌트를 직접 낸다
    for (const kp of [investorA, investorB]) {
      const sig = await connection.requestAirdrop(kp.publicKey, 2 * LAMPORTS_PER_SOL);
      await connection.confirmTransaction(sig, "confirmed");
    }

    // 정산 토큰: 일반 SPL Token, decimals 0 (원화 예치 토큰 가정)
    settlementMint = await createMint(connection, payer, payer.publicKey, null, 0);
    const ata = async (owner: PublicKey) =>
      (await getOrCreateAssociatedTokenAccount(connection, payer, settlementMint, owner)).address;
    aToken = await ata(investorA.publicKey);
    bToken = await ata(investorB.publicKey);
    keeperToken = await ata(keeper.publicKey);
    attackerToken = await ata(attacker.publicKey);
    originatorToken = await ata(originator.publicKey);
    feeToken = await ata(feeRecipient.publicKey);
    await mintTo(connection, payer, settlementMint, aToken, payer, 1_000_000);
    await mintTo(connection, payer, settlementMint, bToken, payer, 10_000);
    await mintTo(connection, payer, settlementMint, keeperToken, payer, FACE_TOTAL);
    await mintTo(connection, payer, settlementMint, attackerToken, payer, 1_000);

    // 수익증권 mint: Token-2022, decimals 0, DefaultAccountState=Frozen, 권한 = Pool PDA
    const mintLen = getMintLen([ExtensionType.DefaultAccountState]);
    const lamports = await connection.getMinimumBalanceForRentExemption(mintLen);
    await sendAndConfirmTransaction(
      connection,
      new Transaction().add(
        SystemProgram.createAccount({
          fromPubkey: payer.publicKey,
          newAccountPubkey: shareMint.publicKey,
          space: mintLen,
          lamports,
          programId: TOKEN_2022_PROGRAM_ID,
        }),
        createInitializeDefaultAccountStateInstruction(
          shareMint.publicKey,
          AccountState.Frozen,
          TOKEN_2022_PROGRAM_ID
        ),
        createInitializeMintInstruction(shareMint.publicKey, 0, poolPda, poolPda, TOKEN_2022_PROGRAM_ID)
      ),
      [payer, shareMint]
    );

    // 투자자 수익증권 계좌(ATA) — 생성 즉시 동결 상태
    aShare = await createAssociatedTokenAccount(
      connection, payer, shareMint.publicKey, investorA.publicKey, undefined, TOKEN_2022_PROGRAM_ID
    );
    bShare = await createAssociatedTokenAccount(
      connection, payer, shareMint.publicKey, investorB.publicKey, undefined, TOKEN_2022_PROGRAM_ID
    );

    // 풀 생성
    await program.methods
      .createPool(poolId, new BN(FACE_TOTAL), new BN(RAISE_CAP), FEE_BPS, BUFFER_BPS, {
        keeper: keeper.publicKey,
        kycAuthority: kyc.publicKey,
        originator: originator.publicKey,
        feeRecipient: feeRecipient.publicKey,
      })
      .accountsPartial({
        authority: payer.publicKey,
        pool: poolPda,
        shareMint: shareMint.publicKey,
        settlementMint,
        vault: vaultPda,
        shareTokenProgram: TOKEN_2022_PROGRAM_ID,
        settlementTokenProgram: TOKEN_PROGRAM_ID,
        systemProgram: SystemProgram.programId,
      })
      .rpc();

    // 채권 2건 등록(60만 + 40만 = 액면 100만)
    const maturity = new BN(Math.floor(Date.now() / 1000) + 60 * 86_400);
    const docs: [number, number, any][] = [
      [1, 600_000, { kSure: {} }],
      [2, 400_000, { letterOfCredit: {} }],
    ];
    for (const [n, face, support] of docs) {
      const hash = createHash("sha256").update(`BL-BUSAN-${n}`).digest();
      await program.methods
        .registerReceivable([...rid(n)], new BN(face), 300, maturity, [...hash], support)
        .accountsPartial({
          authority: payer.publicKey,
          pool: poolPda,
          receivable: receivablePda(rid(n)),
          systemProgram: SystemProgram.programId,
        })
        .rpc();
    }

    // KYC: 투자자 A 만 화이트리스트 등록(thaw)
    await program.methods
      .approveInvestor()
      .accountsPartial({
        kycAuthority: kyc.publicKey,
        pool: poolPda,
        shareMint: shareMint.publicKey,
        investorShare: aShare,
        shareTokenProgram: TOKEN_2022_PROGRAM_ID,
      })
      .signers([kyc])
      .rpc();
  });

  it("실패: 1조각 미만(999원) 청약은 BelowOneShare", async () => {
    await expectError(subscribe(investorA, 999, aToken, aShare), "BelowOneShare");
  });

  it("실패: 동결(KYC 미등록) 계정 청약은 AccountNotWhitelisted", async () => {
    await expectError(subscribe(investorB, 1_000, bToken, bShare), "AccountNotWhitelisted");
    const acc = await getAccount(connection, bShare, undefined, TOKEN_2022_PROGRAM_ID);
    assert.isTrue(acc.isFrozen);
    assert.equal(Number(acc.amount), 0);
    assert.equal(await balance(bToken), 10_000);
  });

  it("정상 ① 청약: 939,500원 → 939조각, 939,000원만 납입", async () => {
    await subscribe(investorA, 939_500, aToken, aShare);
    assert.equal(await balance(aShare, TOKEN_2022_PROGRAM_ID), 939);
    assert.equal(await balance(vaultPda), 939 * SHARE_PRICE);
    assert.equal(await balance(aToken), 1_000_000 - 939_000);
    const pool = await program.account.pool.fetch(poolPda);
    assert.equal(pool.raised.toNumber(), RAISE_CAP);
    assert.equal(pool.sharesOutstanding.toNumber(), 939);
  });

  it("실패: 풀 한도 초과 청약은 PoolFull", async () => {
    await expectError(subscribe(investorA, 1_000, aToken, aShare), "PoolFull");
  });

  it("정상 ② 매입대금 지급: vault → 채권 매도인", async () => {
    await program.methods
      .disburse()
      .accountsPartial({
        authority: payer.publicKey,
        pool: poolPda,
        settlementMint,
        vault: vaultPda,
        originatorToken,
        settlementTokenProgram: TOKEN_PROGRAM_ID,
      })
      .rpc();
    assert.equal(await balance(originatorToken), RAISE_CAP);
    assert.equal(await balance(vaultPda), 0);
  });

  it("실패: 권한 없는 keeper 의 회수 보고는 Unauthorized", async () => {
    await expectError(report(attacker, attackerToken, rid(1), 1_000), "Unauthorized");
  });

  it("정상 ③ 회수 보고: 2건 모두 Paid, 회수액이 vault 로 입금", async () => {
    await report(keeper, keeperToken, rid(1), 600_000);
    await report(keeper, keeperToken, rid(2), 400_000);
    assert.equal(await balance(vaultPda), FACE_TOTAL);
    const pool = await program.account.pool.fetch(poolPda);
    assert.equal(pool.settledCount, 2);
    assert.equal(pool.collected.toNumber(), FACE_TOTAL);
  });

  it("실패: 같은 채권 중복 정산은 AlreadySettled", async () => {
    await expectError(report(keeper, keeperToken, rid(1), 600_000), "AlreadySettled");
  });

  it("정상 ④ 정산 마감: 수수료 3,500 → 선순위 950,000 → 후순위 46,500", async () => {
    await program.methods
      .closePool()
      .accountsPartial({
        authority: payer.publicKey,
        pool: poolPda,
        settlementMint,
        vault: vaultPda,
        feeToken,
        originatorToken,
        settlementTokenProgram: TOKEN_PROGRAM_ID,
      })
      .rpc();
    const pool = await program.account.pool.fetch(poolPda);
    assert.equal(pool.fees.toNumber(), 3_500);
    assert.equal(pool.toSenior.toNumber(), 950_000);
    assert.equal(pool.toJunior.toNumber(), 46_500);
    assert.isTrue("closed" in pool.status);
    assert.equal(await balance(feeToken), 3_500);
    assert.equal(await balance(originatorToken), RAISE_CAP + 46_500);
    assert.equal(await balance(vaultPda), 950_000);
    const expectedPps = new BN(950_000).mul(PAYOUT_SCALE).div(new BN(939));
    assert.equal(pool.payoutPerShare.toString(), expectedPps.toString());
  });

  it("정상 ⑤ 인출: 939조각 소각 → 선순위 원리금 수령", async () => {
    const pool = await program.account.pool.fetch(poolPda);
    const expected = new BN(939).mul(pool.payoutPerShare).div(PAYOUT_SCALE).toNumber();
    const before = await balance(aToken);

    await program.methods
      .redeem()
      .accountsPartial({
        investor: investorA.publicKey,
        pool: poolPda,
        investorBook: bookPda(investorA.publicKey),
        shareMint: shareMint.publicKey,
        settlementMint,
        investorShare: aShare,
        investorToken: aToken,
        vault: vaultPda,
        shareTokenProgram: TOKEN_2022_PROGRAM_ID,
        settlementTokenProgram: TOKEN_PROGRAM_ID,
        systemProgram: SystemProgram.programId,
      })
      .signers([investorA])
      .rpc();

    assert.equal(expected, 949_999); // 조각당 지급액 내림으로 1원 미만 잔여(dust)가 vault 에 남는다
    assert.equal((await balance(aToken)) - before, expected);
    assert.equal(await balance(aShare, TOKEN_2022_PROGRAM_ID), 0);
    const book = await program.account.investorBook.fetch(bookPda(investorA.publicKey));
    assert.equal(book.claimed.toNumber(), expected);
    assert.equal(book.contributed.toNumber(), RAISE_CAP);
  });
});
