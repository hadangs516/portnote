# 검증 기록 — 코드 감사와 재현 방법

이 문서는 "무엇을 확인했고, 무엇이 아직 확인되지 않았는지"를 구분해 기록합니다.
심사위원이 같은 절차로 다시 확인할 수 있도록 명령을 그대로 적었습니다.

## 1. 검증 이력

| 날짜 | 환경 | 방법 | 결과 |
|---|---|---|---|
| 2026-12-06 | rustc 1.100.1, anchor-lang/anchor-spl 0.30.1 고정 | `cargo check` | **컴파일 통과** (오류 0, 경고 19) |
| 2026-12-06 | Solana 1.18.26 (platform-tools v1.41, rustc 1.75) | `anchor build` | **`portnote.so` 486,504 B 생성** |
| 2026-12-06 | `solana-test-validator 1.18.26` + `ts-mocha` | `anchor test --skip-build` | **통합 테스트 10건 통과** |
| 2026-12-06 | python 3.12 | `python3 -m unittest discover -s tests` | **12건 통과 (`OK`)** |
| 2026-12-06 | TypeScript 5.6.3 파서 | `tests/portnote.ts` 구문 분석 | 구문 오류 0 |

`anchor test` 는 `anchor test` 자체 검증기가 `rpc port: 8899 is already in use` 로 막히는
경우가 있어, 검증기를 따로 띄우고 `--skip-build --skip-local-validator --skip-deploy` 로
실행했습니다.

## 2. 초기 소스(v1) 감사 — 24건

2026-12-06, Anchor 0.30.1 로 원본을 직접 컴파일하고 코드를 읽어 찾은 결함입니다.
`확인` 열은 **컴파일**=실제 컴파일 오류로 확인, **빌드**=수정본 빌드 중 부딪힌 문제,
**판단**=코드 판독.

| # | 위치 | 문제 | 유형 | 처리 | 확인 |
|---|---|---|---|---|---|
| 1 | `declare_id!` | base58 디코딩 결과 31바이트 | 빌드 실패 | 유효 키로 교체 + `anchor keys sync` 안내 | 컴파일 |
| 2 | `subscribe` + Cargo.toml | `init_if_needed` 사용, feature 미선언 | 빌드 실패 | `anchor-lang` features 에 추가 | 컴파일 |
| 3 | `subscribe` | `token_interface::mint_to_checked` 가 anchor-spl 0.30.1 에 없음 | 빌드 실패 | `mint_to`/`MintTo` 로 교체 | 컴파일 |
| 4 | `close_pool` | 서명자에 `has_one`(E0609), 빼면 권한 검사 소실 | 빌드 실패+보안 | `has_one` 을 Pool 계정으로 이동 | 컴파일 |
| 5 | `subscribe` | `&mut pool` 이 살아 있는 동안 `pool.to_account_info()`(E0502) | 빌드 실패 | CPI 전에 값 복사, 변경은 CPI 뒤 | 컴파일 |
| 6 | `Cargo.lock` | lock v4 를 Solana platform-tools cargo 1.75 가 못 읽음 | 빌드 실패 | lock `version = 3` | 빌드 |
| 7 | 의존성 | blake3 1.8.9 → ctutils 0.4.8 이 edition2024 요구 | 빌드 실패 | blake3 1.5.5 고정 | 빌드 |
| 8 | 의존성 | Anchor IDL 빌드의 proc-macro2 버전 충돌 | 빌드 실패 | proc-macro2 1.0.94 고정 | 부분 확인 |
| 9 | Cargo.toml | `idl-build` 에 anchor-spl/idl-build 누락 | 빌드 실패 | features 추가 | 판단 |
| 10 | 배포 키 | 클론 시 keypair 불일치 → 전 명령 실패 | 런타임 | README 첫 단계에 `anchor keys sync` | 판단 |
| 11 | `subscribe` | `units = krw×1000/1000 = krw` → 1,000원에 1,000조각 | 런타임 | `units = amount / share_price` | 판단 |
| 12 | `redeem` | 조각만 소각, 투자자에게 지급 없음 | 런타임(치명) | vault → 투자자 `transfer_checked` 추가 | 판단 |
| 13 | 전체 | KYC thaw/freeze 명령·freeze authority 없음 | 기능 누락 | `approve_investor`·`revoke_investor` 추가, freeze authority = Pool PDA | 판단 |
| 14 | `close_pool` | 미정산 채권 확인 없음 | 런타임 | `receivable_count == settled_count` 검사 | 판단 |
| 15 | `close_pool` | `buffer_bps` 미사용(95/5 미반영), 수수료 계산만 하고 미이체 | 런타임 | 워터폴 계산 + 수수료·후순위 실제 이체 | 판단 |
| 16 | `report_collection` | 숫자만 기록, vault 입금 없음 | 런타임 | keeper → vault 실제 입금, Funded 단계에서만 허용 | 판단 |
| 17 | `subscribe` | 정산 토큰과 수익증권에 토큰 프로그램 하나만 | 런타임 | `share_token_program`/`settlement_token_program` 분리 | 판단 |
| 18 | `create_pool` | 수익증권 mint 형식·vault 소유자 미검증 | 보안 | mint 형식 검사, vault 를 Pool 소유 PDA 로 생성 | 판단 |
| 19 | `subscribe` | 정산 mint·투자자 토큰 계정 제약 없음 | 보안 | `token::mint`·`token::authority`·`token::token_program` 추가 | 판단 |
| 20 | `redeem` | 지급 근거가 InvestorBook(토큰 이전 시 불일치) | 런타임 | 실제 토큰 잔고 기준 계산 | 판단 |
| 21 | 전체 | 납입금을 채권 매도인에게 보내는 경로 없음 | 구조 | `disburse` 추가 | 판단 |
| 22 | `register_receivable` | 액면 누적 무검사, 만기·할인율 검증 없음 | 런타임(경미) | `checked_add`·만기·할인율·상태 검사 | 판단 |
| 23 | keeper | 단일 키 → 기획서의 2-of-3 과 불일치 | 설계 | keeper 주소에 Squads 2-of-3 멀티시그 vault 지정 | 판단 |
| 24 | `CreditSupport` | `None` 이 `Option::None` 과 혼동 | 가독성 | `Unsecured` 로 변경 | 판단 |

**결함이 아닌 것으로 확인**: u128 계정 공간(`InitSpace` 16바이트) / 원본 `create_pool`·`subscribe` 의
pool PDA seed·bump 일치.

## 3. 남은 한계 (수정본에도 남아 있음)

- 정산 토큰이 Token-2022 transfer-fee 확장이면 장부와 잔고가 어긋남(미지원)
- 조각당 지급액 내림 → 1원 미만 dust 잔존
- KYC 재동결 계정은 인출도 차단(정책)
- IDL 생성 경로(`--features idl-build`)는 환경을 탑니다. 2026-12-06 재시도에서 stable +
  `--cfg procmacro2_semver_exempt` 는 `ark-bn254` 의 `MontFp` 매크로에서 실패했습니다(같은 날
  다른 환경에서는 우회 추출로 9건 통과). `anchor build` 가 쓰는 nightly 경로가 정상 경로이며,
  프로그램 본체 컴파일과는 무관합니다.

## 4. 재현 방법

```bash
git clone <repo> && cd portnote
anchor keys sync
anchor build                 # → target/deploy/portnote.so

# 로컬 검증기 + 테스트
solana-test-validator -r &
anchor test --skip-build --skip-local-validator --skip-deploy

# 파이썬 규칙 테스트
python3 -m unittest discover -s tests -v
```

의존성 문제가 나오면:

```bash
cargo update -p blake3 --precise 1.5.5
cargo update -p proc-macro2 --precise 1.0.94
# Cargo.lock 첫 줄 version = 4 → 3
```
