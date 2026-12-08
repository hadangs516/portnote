# 시연 흐름 (5분) — 온체인 정산 전 과정

> 대상: 부산 블록체인 해커톤 2026 데모데이(12/15) 및 온라인 예선 제출용 시연
> 준비물: `anchor build` 완료, `solana-test-validator` 기동, 별도 터미널에서 `solana logs`

## 0. 사전 준비 (시연 전 실행)

```bash
anchor keys sync          # 클론 직후 1회
anchor build
solana-test-validator -r &                 # 로컬 검증기
solana config set --url localhost
solana logs portnote... &                  # 이벤트/로그를 화면에 띄워 둔다
```

## 1. 시나리오 요약

| 단계 | 명령 | 화면에 보여줄 것 | 기대 결과 |
|---|---|---|---|
| ① 풀 생성 | `create_pool` | 수익증권 mint 형식 검사·vault PDA | `Pool.status = Subscribing` |
| ② 채권 등록 | `register_receivable` ×2 | 서류 해시 32바이트 | 등록 액면 1,000,000 = face_total |
| ③ KYC | `approve_investor` | 투자자 A 계정만 thaw | A는 해제, B는 동결 유지 |
| ④ 실패 시연 | `subscribe` (999원) | 오류 로그 | `BelowOneShare` |
| ⑤ 실패 시연 | `subscribe` (B, 동결 계정) | 오류 로그 | `AccountNotWhitelisted` |
| ⑥ 청약 | `subscribe` (939,500원) | vault 잔고 변화 | 939조각 발행, **939,000원만 납입** |
| ⑦ 매입대금 | `disburse` | vault → 채권 매도인 | vault 0, originator 939,000 |
| ⑧ 회수 보고 | `report_collection` ×2 | keeper → vault 입금 | vault 1,000,000, 채권 2건 Paid |
| ⑨ 실패 시연 | `report_collection` 재호출 | 오류 로그 | `AlreadySettled` |
| ⑩ 정산 마감 | `close_pool` | 워터폴 이벤트 | 수수료 3,500 / 선순위 950,000 / 후순위 46,500 |
| ⑪ 인출 | `redeem` | 투자자 잔고 | 949,999원 수령, 조각 0 |

## 2. 시연용 수치 (테스트 코드와 동일)

- 액면 총액 1,000,000원 (채권 2건: 600,000 + 400,000)
- 납입 한도 939,000원 (선순위 액면 950,000원의 93.9%)
- 수수료 0.35% (35bps), 후순위 5% (500bps), 조각가 1,000원
- 정산 결과: 수수료 **3,500** → 선순위 **950,000** → 후순위 **46,500**
- 투자자 인출: 939조각 → **949,999원** (원금 939,000 + 수익 10,999, 내림으로 1원 dust)

## 3. 화면 없이 보여주는 방법 (대안)

프론트엔드 없이도 다음 세 가지로 "실제로 돈다"를 증명할 수 있습니다.

1. **테스트 실행 로그** — `anchor test` 의 10개 `it(...)` 통과 출력
2. **이벤트 로그** — `solana logs` 에 찍히는 `PoolClosed`, `Redeemed`, `Disbursed`, `CollectionReported`
3. **계정 덤프** — `solana account <pool_pda> --output json` 로 `to_senior`·`to_junior`·
   `payout_per_share`·`status` 값 확인

## 4. 발표 대본과의 연결

| 발표 구간 | 시연 |
|---|---|
| 0:00 문제 — 부산 수출의 60일 | 기획서 2장 수치 |
| 0:50 구조 — 3중 검증과 워터폴 | 기획서 3~4장 |
| 2:00 시연 — 등록 → 청약 → 만기 분배 | 위 ①~⑩ |
| 3:30 수치 — 수익률 5.41/6.07%, 스트레스 원금 손실 0 | `settlement_report.md` |
| 4:20 확장 — 부산 물류·선박 RWA | 기획서 11장 |

## 5. 시연 시 주의

- `anchor keys sync` 를 하지 않은 클론에서는 모든 명령이 `DeclaredProgramIdMismatch` 로 실패합니다.
- 투자자 키페어에 SOL(InvestorBook 렌트용)이 있어야 청약이 됩니다. 테스트는 `requestAirdrop` 을
  쓰므로 로컬 검증기에서만 동작합니다(devnet 수도꼭지는 닫혀 있음).
- 동결 계정 청약 실패는 **정상 동작**입니다. 실패를 시연하는 구간임을 미리 말해 두세요.
