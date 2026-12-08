"""PortNote 정산 시뮬레이터 (v3)

v3 변경 (2차 심사 지적 반영)
- 1단계(은행 매입분)와 2단계(수출자 직접 양도) 풀을 분리해 각각 계산
- 손실 라벨 분리: '원금 손실'과 '약정수익 미달'을 구분
- 후순위 실수령은 수수료 차감 후 금액으로 표기
- 무보증 상한을 10%로 낮춤(15% × 회수율 40% = 6% > 후순위 5% 였음)

실행: python3 tools/settlement_sim.py --out out
"""
from __future__ import annotations

import argparse
import csv
import json
import os
from dataclasses import asdict, dataclass
from datetime import date, timedelta

ASSUMPTIONS = {
    "fee_bps_of_face": 35,        # 플랫폼 25bp + 신탁·계좌관리 10bp (액면 대비)
    "senior_share": 0.95,          # 선순위 원리금 = 액면의 95%
    "sub_share": 0.05,             # 후순위(2단계: 수출기업 유보 / 1단계: 은행 유보)
    "unguaranteed_cap": 0.10,      # 무보증 비중 상한
    "unguaranteed_recovery": 0.60,
    "stage1_rate": {"lc": 0.052, "guaranteed": 0.055},
    "stage2_rate": {"guaranteed": 0.060, "lc": 0.056, "unguaranteed": 0.085},
}

BASE = date(2027, 3, 2)


@dataclass
class Receivable:
    rid: str
    exporter: str
    destination: str
    terms: str
    credit_support: str
    face_krw: int
    days: int
    rate: float
    stage: int

    @property
    def senior_claim(self) -> float:
        return self.face_krw * ASSUMPTIONS["senior_share"]

    @property
    def investor_principal(self) -> float:
        return self.senior_claim / (1 + self.rate * self.days / 365)


def _mk(stage: int, spec) -> list[Receivable]:
    out = []
    key = {"K-SURE": "guaranteed", "LC": "lc", "NONE": "unguaranteed"}
    table = ASSUMPTIONS["stage1_rate"] if stage == 1 else ASSUMPTIONS["stage2_rate"]
    for rid, exporter, dest, terms, support, face, days in spec:
        out.append(Receivable(rid, exporter, dest, terms, support, face, days,
                              table[key[support]], stage))
    return out


def build_pool_stage1() -> list[Receivable]:
    """1단계: 은행이 K-SURE 포페이팅 보험으로 매입한 Usance L/C 채권. 무보증 없음."""
    spec = [
        ("PN1-01", "부산 강서구 전력기기 B사", "미국", "Usance L/C 90일", "K-SURE", 210_000_000, 90),
        ("PN1-02", "부산 사하구 조선기자재 D사", "싱가포르", "Usance L/C 90일", "LC", 165_000_000, 90),
        ("PN1-03", "부산 영도구 수산물 I사", "미국", "Usance L/C 60일", "K-SURE", 98_000_000, 60),
        ("PN1-04", "PN1-04 부산 남구 화학소재 G사", "중국", "Usance L/C 75일", "K-SURE", 142_000_000, 75),
        ("PN1-05", "부산 기장군 수산가공 C사", "일본", "Usance L/C 60일", "LC", 88_000_000, 60),
        ("PN1-06", "부산 동래구 전자부품 J사", "멕시코", "Usance L/C 90일", "K-SURE", 176_000_000, 90),
        ("PN1-07", "부산 상사 포장재 H사", "일본", "Usance L/C 45일", "LC", 63_000_000, 45),
        ("PN1-08", "부산 사상구 섬유 L사", "베트남", "Usance L/C 60일", "K-SURE", 58_000_000, 60),
    ]
    return _mk(1, spec)


def build_pool_stage2() -> list[Receivable]:
    """2단계: 수출자가 직접 오리지네이션. T/T 후불·D/P 포함, 무보증 10% 이내."""
    spec = [
        ("PN2-01", "부산 사상구 자동차부품 A사", "미국", "외상 60일", "K-SURE", 118_000_000, 60),
        ("PN2-02", "부산 강서구 전력기기 B사", "미국", "Usance L/C 90일", "LC", 152_000_000, 90),
        ("PN2-03", "부산 기장군 수산가공 C사", "일본", "외상 45일", "K-SURE", 74_000_000, 45),
        ("PN2-04", "부산 사하구 조선기자재 D사", "싱가포르", "Usance L/C 90일", "LC", 96_000_000, 90),
        ("PN2-05", "부산 해운대구 화장품 E사", "중국", "외상 60일", "K-SURE", 63_000_000, 60),
        ("PN2-06", "부산 금정구 기계부품 F사", "베트남", "D/P 45일", "NONE", 48_000_000, 45),
        ("PN2-07", "부산 남구 화학소재 G사", "중국", "외상 75일", "K-SURE", 87_000_000, 75),
        ("PN2-08", "부산 북구 포장재 H사", "일본", "외상 60일", "NONE", 39_000_000, 60),
        ("PN2-09", "부산 영도구 수산물 I사", "미국", "Usance L/C 60일", "LC", 71_000_000, 60),
        ("PN2-10", "부산 동래구 전자부품 J사", "멕시코", "외상 90일", "K-SURE", 104_000_000, 90),
        ("PN2-11", "부산 강서구 철강가공 K사", "인도네시아", "D/P 30일", "NONE", 52_000_000, 30),
        ("PN2-12", "부산 사상구 섬유 L사", "베트남", "외상 60일", "K-SURE", 96_000_000, 60),
    ]
    return _mk(2, spec)


def build_pool() -> list[Receivable]:
    """하위 호환: 2단계 풀."""
    return build_pool_stage2()


def totals(pool: list[Receivable]) -> dict:
    face = sum(r.face_krw for r in pool)
    principal = sum(r.investor_principal for r in pool)
    claim = sum(r.senior_claim for r in pool)
    profit = claim - principal
    fees = face * ASSUMPTIONS["fee_bps_of_face"] // 10_000
    w_days = sum(r.investor_principal * r.days for r in pool) / principal
    sub_net = face * ASSUMPTIONS["sub_share"] - fees
    issuer_cost = (face - principal - sub_net) / principal * 365 / w_days
    return {
        "stage": pool[0].stage,
        "count": len(pool),
        "face_krw": face,
        "investor_principal_krw": round(principal),
        "senior_claim_krw": round(claim),
        "investor_profit_krw": round(profit),
        "fees_krw": fees,
        "investor_yield_annual_pct": round(profit / principal * 365 / w_days * 100, 2),
        "weighted_avg_days": round(w_days, 1),
        "guaranteed_share_pct": round(sum(r.face_krw for r in pool if r.credit_support != "NONE") / face * 100, 1),
        "issuer_cost_annual_pct": round(issuer_cost * 100, 2),        "sub_retained_krw": round(face * ASSUMPTIONS["sub_share"]),
        "sub_net_after_fees_krw": round(face * ASSUMPTIONS["sub_share"] - fees),
    }


def waterfall(pool: list[Receivable], default_ids: set[str] | None = None) -> dict:
    default_ids = default_ids or set()
    face = sum(r.face_krw for r in pool)
    claim = sum(r.senior_claim for r in pool)
    principal = sum(r.investor_principal for r in pool)
    fees = face * ASSUMPTIONS["fee_bps_of_face"] // 10_000

    collected = sum(
        (r.face_krw * ASSUMPTIONS["unguaranteed_recovery"]) if r.rid in default_ids else r.face_krw
        for r in pool
    )
    available = collected - fees
    to_senior = min(available, claim)
    to_sub = max(0.0, available - claim)
    profit = max(0.0, to_senior - principal)
    principal_loss = max(0.0, principal - to_senior)
    w_days = sum(r.investor_principal * r.days for r in pool) / principal
    return {
        "collected_krw": round(collected),
        "fees_krw": fees,
        "to_senior_krw": round(to_senior),
        "senior_claim_krw": round(claim),
        "to_subordinated_krw": round(to_sub),
        "investor_profit_krw": round(profit),
        "investor_principal_loss_krw": round(principal_loss),
        "investor_principal_loss_pct": round(principal_loss / principal * 100, 2),
        "shortfall_vs_claim_krw": round(max(0.0, claim - to_senior)),
        "yield_annual_pct": round(profit / principal * 365 / w_days * 100, 2),
    }


def monthly_flows(pool: list[Receivable]) -> list[dict]:
    rows: dict[str, dict] = {}
    for idx, r in enumerate(pool):
        issued = BASE + timedelta(days=idx * 6)
        key = (issued + timedelta(days=r.days)).strftime("%Y-%m")
        row = rows.setdefault(key, {"month": key, "face_krw": 0, "investor_receipt_krw": 0, "count": 0})
        row["face_krw"] += r.face_krw
        row["investor_receipt_krw"] += r.senior_claim
        row["count"] += 1
    return [rows[k] for k in sorted(rows)]


def write_outputs(out_dir: str) -> dict:
    os.makedirs(out_dir, exist_ok=True)
    p1, p2 = build_pool_stage1(), build_pool_stage2()
    t1, t2 = totals(p1), totals(p2)
    s2_single = waterfall(p2, {"PN2-06"})
    s2_three = waterfall(p2, {"PN2-06", "PN2-08", "PN2-11"})
    s1_none = waterfall(p1)

    with open(os.path.join(out_dir, "settlement_flows.csv"), "w", newline="", encoding="utf-8-sig") as fh:
        w = csv.writer(fh)
        w.writerow(["단계", "채권ID", "수출기업", "수입국", "결제조건", "신용보강", "액면(원)", "일수",
                    "투자자 수익률", "투자자 납입(원)", "선순위 원리금(원)"])
        for r in p1 + p2:
            w.writerow([r.stage, r.rid, r.exporter, r.destination, r.terms, r.credit_support, r.face_krw,
                        r.days, r.rate, round(r.investor_principal), round(r.senior_claim)])

    summary = {"assumptions": ASSUMPTIONS, "stage1": t1, "stage2": t2,
               "stress_s2_single": s2_single, "stress_s2_three": s2_three, "stage1_base": s1_none,
               "monthly_stage2": monthly_flows(p2),
               "receivables": [asdict(r) for r in p1 + p2]}
    with open(os.path.join(out_dir, "settlement_summary.json"), "w", encoding="utf-8") as fh:
        json.dump(summary, fh, ensure_ascii=False, indent=2)

    L = ["# 포트노트 정산 시뮬레이션 결과 (v3)\n"]
    L.append("1단계(은행 매입분)와 2단계(수출자 직접 양도)를 분리 계산. 금리·회수율은 가정치다.\n")
    for title, t in (("1단계 — 은행 포페이팅 매입분 (무보증 0%)", t1),
                     ("2단계 — 수출자 직접 오리지네이션 (무보증 10% 이내)", t2)):
        L.append(f"## {title}\n")
        L.append("| 항목 | 값 |\n|---|---|")
        for k, v in [("건수", f"{t['count']}건"), ("액면 합계", f"{t['face_krw']:,}원"),
                     ("투자자 납입", f"{t['investor_principal_krw']:,}원"),
                     ("선순위 원리금", f"{t['senior_claim_krw']:,}원"),
                     ("투자자 수익", f"{t['investor_profit_krw']:,}원"),
                     ("투자자 연환산 수익률", f"**{t['investor_yield_annual_pct']}%**"),
                     ("수출기업 총비용(연환산)", f"{t['issuer_cost_annual_pct']}%"),
                     ("가중평균 회수기간", f"{t['weighted_avg_days']}일"),
                     ("수수료", f"{t['fees_krw']:,}원"),
                     ("후순위 유보(수수료 차감 후)", f"{t['sub_net_after_fees_krw']:,}원"),
                     ("신용보강 비중", f"{t['guaranteed_share_pct']}%")]:
            L.append(f"| {k} | {v} |")
        L.append("")
    L.append("## 2단계 스트레스 (무보증 채권 부도)\n")
    L.append("| 시나리오 | 회수액 | 선순위 지급 | 원금 손실 | 약정수익 미달 | 그 경우 연환산 |")
    L.append("|---|---|---|---|---|---|")
    for name, s in (("무보증 1건 부도(회수 60%)", s2_single), ("무보증 3건 부도", s2_three)):
        L.append(f"| {name} | {s['collected_krw']:,}원 | {s['to_senior_krw']:,}원 | "
                 f"{s['investor_principal_loss_krw']:,}원 | {s['shortfall_vs_claim_krw']:,}원 | {s['yield_annual_pct']}% |")
    L.append("\n## 2단계 월별 만기 현금흐름\n")
    L.append("| 만기월 | 건수 | 액면 유입 | 투자자 수령 |\n|---|---|---|---|")
    for m in monthly_flows(p2):
        L.append(f"| {m['month']} | {m['count']} | {m['face_krw']:,}원 | {m['investor_receipt_krw']:,.0f}원 |")
    L.append("\n> 무보증 상한을 15%→10%로 낮췄다. 15% × 손실률 40% = 6%가 후순위 5%를 넘기 때문이다.")
    with open(os.path.join(out_dir, "settlement_report.md"), "w", encoding="utf-8") as fh:
        fh.write("\n".join(L) + "\n")
    return summary


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default="out")
    args = ap.parse_args()
    s = write_outputs(args.out)
    print(json.dumps({"stage1": s["stage1"], "stage2": s["stage2"], "stress_three": s["stress_s2_three"]},
                     ensure_ascii=False, indent=2))
