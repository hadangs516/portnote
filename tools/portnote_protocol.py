"""PortNote 프로토콜 참조 구현 (v3 — 문서 5.3과 동일한 모델)

액면을 두 층으로 나눈다.
  선순위(투자자) 95% : 투자자가 오늘 납입하고 만기에 선순위 원리금을 받는다
  후순위 5%          : 1단계는 매각 은행, 2단계는 수출기업이 유보하고 만기에 잔여를 받는다
만기 회수액에서 ① 수수료 ② 선순위 ③ 후순위 순서로 지급한다.
부도가 나면 후순위가 먼저 사라지고, 그걸 넘는 손실만 투자자 원금에 닿는다.

숫자는 tools/settlement_sim.py 와 같은 가정을 쓴다.
"""
from __future__ import annotations

from dataclasses import dataclass
from decimal import Decimal, ROUND_DOWN

PAR_VALUE = 1000           # 1조각 = 1,000원
UNIT = Decimal("0.0001")
SENIOR_SHARE = Decimal("0.95")
SUB_SHARE = Decimal("0.05")


class NotWhitelisted(Exception):
    """증권계좌(화이트리스트)가 아닌 계정은 수익증권을 받거나 이전할 수 없다."""


@dataclass
class Pool:
    """만기 전 수출채권 묶음.

    face_total: 액면 합계, rate: 투자자 약정 수익률(연), days: 가중평균 회수기간
    """
    face_total: int
    rate: float = 0.0607
    days: float = 68.4
    fee_bps: int = 35
    raised: int = 0
    shares_outstanding: int = 0
    collected: int = 0

    @property
    def senior_claim(self) -> int:
        return int(Decimal(self.face_total) * SENIOR_SHARE)

    @property
    def sub_retained(self) -> int:
        return self.face_total - self.senior_claim

    def fees(self) -> int:
        return self.face_total * self.fee_bps // 10_000

    def share_price(self) -> Decimal:
        return Decimal(PAR_VALUE)

    def target_principal(self) -> int:
        """선순위 원리금을 약정 수익률로 할인한 오늘의 납입액."""
        return int(self.senior_claim / (1 + self.rate * self.days / 365))


def subscribe(pool: Pool, krw: int, whitelisted: bool) -> int:
    """투자자 납입 → 조각 발행(1조각 1,000원 액면). 화이트리스트만 가능."""
    if not whitelisted:
        raise NotWhitelisted("KYC 미완료 계정")
    if krw <= 0:
        raise ValueError("납입액이 0 이하")
    units = (Decimal(krw) / pool.share_price()).to_integral_value(rounding=ROUND_DOWN)
    if units <= 0:
        raise ValueError("조각 1개 미만")
    if pool.raised + int(units) * PAR_VALUE > pool.face_total:
        raise ValueError("풀 한도 초과")
    pool.raised += int(units) * PAR_VALUE
    pool.shares_outstanding += int(units)
    return int(units)


def settle(pool: Pool) -> dict:
    """만기 회수액을 워터폴로 배분한다.

    반환값에서 principal_loss(투자자 원금 손실)와
    shortfall_vs_claim(약정 원리금 대비 미달)을 구분한다.
    """
    available = pool.collected - pool.fees()
    senior = pool.senior_claim
    principal = pool.raised
    to_senior = min(available, senior)
    to_sub = max(0, available - senior)
    principal_loss = max(0, principal - to_senior)
    shortfall = max(0, senior - to_senior)
    return {
        "available": available,
        "to_senior": to_senior,
        "to_subordinated": to_sub,
        "investor_profit": max(0, to_senior - principal),
        "principal_loss": principal_loss,
        "shortfall_vs_claim": shortfall,
    }


def payout_per_share(pool: Pool, to_principal_and_profit: int) -> Decimal:
    """조각 1개당 지급액(원, 소수 4자리)."""
    if pool.shares_outstanding == 0:
        return Decimal(0)
    return (Decimal(to_principal_and_profit) / Decimal(pool.shares_outstanding)).quantize(UNIT)


def kyc_gate(transfer_from: bool, transfer_to: bool) -> None:
    """수익증권 이전은 양쪽 계정 모두 화이트리스트여야 한다(기본 동결 계정)."""
    if not (transfer_from and transfer_to):
        raise NotWhitelisted("이전 상대 계정이 동결 상태")
