# 포트노트 (PortNote) — 부산항 수출채권 검증·정산 프로토콜

부산 수출 중소기업의 수출채권(외상수출·Usance L/C)을 3중 대조로 검증하고, 신탁을 통해
수익증권으로 발행해 만기 회수액을 수수료 → 선순위 → 후순위 순서로 분배하는 구조를
설계하고, 그 규칙을 **실행 가능한 코드**로 옮긴 프로토타입입니다.

부산 블록체인 해커톤 2026 **Busan RWA** 트랙 출품 저장소입니다(2026-12-09 제출, 개인 참가).

- 기획서: [`docs/기획서_포트노트.pdf`](docs/기획서_포트노트.pdf) (11쪽, v4)
- 발표자료: [`docs/발표자료_포트노트.pdf`](docs/발표자료_포트노트.pdf) (10장)
- 정산 시뮬레이션 결과: [`settlement_report.md`](settlement_report.md) · 원자료 `settlement_summary.json` · `settlement_flows.csv`
- 아키텍처 문서: `docs/architecture.md` · 시연 흐름: `docs/demo-flow.md` · 검증 기록: `docs/verification.md`

## 단계 구분

| | 1단계 (2027.2 이전, 사모) | 2단계 (2027.2 이후, 공모·조각) |
|---|---|---|
| 기초자산 | 은행이 K-SURE 포페이팅 보험으로 매입한 Usance L/C 채권 | 수출자가 직접 오리지네이션(무보증 10% 이내) |
| 후순위 5% 보유 | 매각 은행 | 수출기업 |
| 투자자 | 적격·전문투자자 사모 | 일반투자자 1,000원 조각 |
| 시뮬레이션 결과 | 수익률 5.41%, 비용 7.16%, 8건·10억 | 수익률 6.07%, 비용 8.05%, 12건·10억 |

## 저장소 구조

| 경로 | 내용 | 상태 |
|---|---|---|
| `programs/portnote/src/lib.rs` | Solana Anchor 프로그램 (발행·KYC·청약·지급·회수 보고·정산·인출, 9개 명령) | **컴파일·통합 테스트 통과** |
| `tests/portnote.ts` | `anchor test` 통합 시나리오 10건 (정상 5건 / 실패 조건 5건) | **10건 전부 통과** |
| `tools/settlement_sim.py` | 1단계·2단계 풀의 만기 현금흐름·워터폴·스트레스 계산 | **실행·검증 완료** |
| `tools/portnote_protocol.py` | 청약 단가, 화이트리스트, 선순위/후순위 배분, 조각당 지급액 | **실행·검증 완료** |
| `tests/test_protocol.py` | 위 규칙 단위 테스트 12건 (기획서 5.3 수치 대조 포함) | **전부 통과 (`OK`)** |
| `docs/` | 아키텍처·시연 흐름·검증 기록 | 작성 완료 |

## 빠른 시작

```bash
# 0) 프로그램 키 동기화 — 클론한 뒤 반드시 먼저 실행
anchor keys sync            # declare_id 와 target/deploy/*-keypair.json 을 맞춘다

# 1) 빌드
anchor build                # 또는 cargo build-sbf

# 2) 통합 테스트 (로컬 검증기 자동 기동)
anchor test

# 3) (빌드 없이) 파이썬 규칙 검증
python3 -m unittest discover -s tests -v      # 12건
python3 tools/settlement_sim.py --out out     # 시뮬레이션 산출물
```

> `anchor keys sync` 를 건너뛰면 클론한 사람의 프로그램 주소가 `declare_id!` 와 달라져
> 모든 명령이 `DeclaredProgramIdMismatch` 로 실패합니다.

### 의존성 고정 (2026-12-06 빌드 기준)

```bash
# Solana 1.18.26 platform-tools 의 cargo 1.75 는 lock v4 를 읽지 못한다
# Cargo.lock 첫 줄이 version = 4 이면 version = 3 으로 바꾼 뒤 커밋
cargo update -p blake3 --precise 1.5.5        # blake3 1.8.x → ctutils 0.4.x 가 edition2024 요구
cargo update -p proc-macro2 --precise 1.0.94  # Anchor 0.30.1 IDL 빌드 경로
```

`package.json` 은 `@solana/spl-token ^0.4.9`, `typescript ^5.6.3` 이상이 필요합니다
(4.x 는 spl-token 타입 정의를 읽지 못합니다).

## 온체인 설계 요약

1. **수익증권 (Token-2022)**
   - mint 는 클라이언트가 미리 만들고 `create_pool` 이 형식을 검사합니다:
     decimals 0 · 발행량 0 · mint/freeze authority = Pool PDA · `DefaultAccountState = Frozen`.
   - 새 토큰 계정은 자동 동결. KYC 권한자가 `approve_investor`(thaw) 한 계정만
     청약·보유·이전·인출이 가능합니다.
   - 1조각 납입가 = 1,000원 × 10^(정산 토큰 decimals).
2. **채권 등록부**
   - 선하증권·인보이스·수출신고필증 해시와 신용보강 유형을 `Receivable` PDA 에 기록.
3. **자금 흐름 (풀 상태: Subscribing → Funded → Closed)**
   - `subscribe`: 투자자 → vault 로 실제 납입(조각 수 × 납입가만 이체).
   - `disburse`: vault 납입금 → 채권 매도인(후순위 보유자) 지급.
   - `report_collection`: keeper 가 회수액을 **vault 로 실제 입금**하고 채권을 정상/부도로 확정.
   - `close_pool`: 수수료·후순위 몫을 즉시 이체하고 선순위 몫을 vault 에 남겨 조각당 지급액 확정.
   - `redeem`: 투자자 **실제 토큰 잔고**를 소각하고 잔고 × 조각당 지급액을 vault 에서 지급.
4. **워터폴**
   - `수수료(등록 액면 × fee_bps) → 선순위(등록 액면 × (1−buffer_bps) × 납입률) → 후순위(나머지 전부)`.
5. **검증 오라클**
   - 프로그램은 `keeper` 한 주소만 검사합니다. **2-of-3 서명은 keeper 주소에 Squads 멀티시그
     vault 를 지정해 강제**합니다(코드 변경 불필요).

## 계정 구조

```
Pool        ─ authority, keeper, kyc_authority, originator, fee_recipient,
              share_mint, settlement_mint, vault, pool_id, share_price,
              face_total, raise_cap, registered_face, receivable_count, settled_count,
              raised, shares_outstanding, collected, fee_bps, buffer_bps,
              fees, to_senior, to_junior, payout_per_share, redeemed_shares, paid_out,
              status, bump, vault_bump
Receivable  ─ pool, rid, face_amount, collected_amount, discount_bps,
              maturity_ts, document_hash, credit_support, status, bump
InvestorBook─ investor, pool, contributed, subscribed_shares, redeemed_shares, claimed, bump
```

`InvestorBook` 는 감사 로그이며 지급 근거가 아닙니다. 지급은 실제 토큰 잔고로 계산하므로,
조각을 이전받은 계정도 인출할 수 있습니다.

## 프로그램 명령

| 명령 | 권한 | 설명 |
|---|---|---|
| `create_pool` | 발행인 | 풀 생성. 수익증권 mint 형식 검사, vault PDA 생성, 수수료·후순위 상한 검증 |
| `register_receivable` | 발행인 | 채권 등록(서류 해시·만기·보증 유형), 액면 합계 검사 |
| `approve_investor` | KYC 권한자 | 화이트리스트 등록 — 동결 계정 thaw |
| `revoke_investor` | KYC 권한자 | 화이트리스트 해제 — 계정 재동결 |
| `subscribe` | 투자자 | 납입 → 조각 발행(동결 계정·1조각 미만·한도 초과는 실패) |
| `disburse` | 발행인 | 청약 마감 — vault 납입금을 채권 매도인에게 지급 |
| `report_collection` | 검증기관 keeper | 회수액을 vault 로 입금하고 채권 확정(중복 보고 불가) |
| `close_pool` | 발행인 | 워터폴 계산, 수수료·후순위 이체, 조각당 지급액 확정 |
| `redeem` | 투자자 | 잔고 소각 후 조각당 지급액 지급 |

## 검증 이력

| 시점 | 방법 | 결과 |
|---|---|---|
| 2026-12-06 | `cargo check` (anchor-lang 0.30.1·anchor-spl 0.30.1 고정) | 프로그램 컴파일 통과 |
| 2026-12-06 | `anchor build` (Solana 1.18.26, 로컬) | `portnote.so` 486,504 B 생성 |
| 2026-12-06 | `anchor test` (solana-test-validator 1.18.26) | 통합 테스트 **10건 통과** |
| 2026-12-06 | `python3 -m unittest` | 프로토콜 규칙 **12건 통과** |

### 정직하게 밝히는 한계

- **devnet 배포는 하지 않았습니다.** devnet 무료 SOL 수도꼭지(`requestAirdrop`)가 닫혀 있어
  실제 서명된 트랜잭션 링크를 남기지 못했습니다. 웹 수도꼭지에서 SOL 을 받은 뒤
  `anchor deploy --provider.cluster devnet` 으로 바로 배포할 수 있습니다.
- 정산 토큰이 **Token-2022 transfer-fee 확장**을 쓰면 장부와 실제 잔고가 어긋납니다.
  현재는 일반 SPL Token(수수료 없는 원화 예치 토큰)을 전제로 합니다.
- 조각당 지급액을 내림하므로 **1원 미만 잔여(dust)** 가 vault 에 남습니다(회수 대상 아님).
- KYC 가 재동결된 계정은 **인출도 막힙니다**(정책상 의도, 규정은 추후 확정).
- 2027년 2월 4일 이전의 분산원장 기록은 법적 증권 장부가 아닙니다. 1단계에서는
  신탁·증권사 기록을 보조하는 감사 로그로만 사용합니다.
- 정산 시뮬레이션의 금리·수수료·회수율은 **가정치**입니다. 실사로 대체해야 합니다.
