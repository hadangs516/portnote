"""포트노트 프로토콜 규칙 테스트 (stdlib unittest)

문서 5.3의 2단계 시뮬레이션과 같은 가정으로 검증한다.
  액면 10억 원, 투자자 수익률 연 6.07%, 가중평균 68.4일, 수수료 35bp
  → 투자자 납입 939,316,396원, 선순위 원리금 950,000,000원

실행: python3 -m unittest discover -s tests -v
"""
import os
import sys
import unittest
from decimal import Decimal

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "tools"))

from portnote_protocol import (  # noqa: E402
    NotWhitelisted, Pool, kyc_gate, payout_per_share, settle, subscribe,
)


def stage2_pool(collected: int = 1_000_000_000) -> Pool:
    pool = Pool(face_total=1_000_000_000, rate=0.0607, days=68.4)
    subscribe(pool, pool.target_principal(), whitelisted=True)
    pool.collected = collected
    return pool


class SubscriptionTest(unittest.TestCase):
    def test_subscription_mints_at_par_value(self):
        pool = Pool(face_total=100_000_000)
        units = subscribe(pool, 10_000, whitelisted=True)
        self.assertEqual(units, 10)
        self.assertEqual(pool.shares_outstanding, 10)
        self.assertEqual(pool.raised, 10_000)

    def test_cannot_oversubscribe_pool(self):
        pool = Pool(face_total=10_000)
        subscribe(pool, 10_000, whitelisted=True)
        with self.assertRaises(ValueError):
            subscribe(pool, 1_000, whitelisted=True)

    def test_non_whitelisted_cannot_subscribe(self):
        pool = Pool(face_total=100_000_000)
        with self.assertRaises(NotWhitelisted):
            subscribe(pool, 10_000, whitelisted=False)

    def test_kyc_gate_blocks_frozen_counterparty(self):
        kyc_gate(True, True)
        with self.assertRaises(NotWhitelisted):
            kyc_gate(True, False)


class TrancheTest(unittest.TestCase):
    def test_senior_and_sub_split_matches_document(self):
        pool = Pool(face_total=1_000_000_000)
        self.assertEqual(pool.senior_claim, 950_000_000)
        self.assertEqual(pool.sub_retained, 50_000_000)

    def test_target_principal_matches_simulation(self):
        pool = Pool(face_total=1_000_000_000, rate=0.0607, days=68.4)
        # 시뮬레이터 출력 939,316,396원과 1% 이내로 일치해야 한다
        self.assertLess(abs(pool.target_principal() - 939_316_396), 10_000)

    def test_sub_net_after_fees(self):
        pool = Pool(face_total=1_000_000_000)
        self.assertEqual(pool.sub_retained - pool.fees(), 46_500_000)


class SettlementTest(unittest.TestCase):
    def test_full_collection_pays_senior_then_sub(self):
        pool = stage2_pool()
        r = settle(pool)
        self.assertEqual(r["principal_loss"], 0)
        self.assertEqual(r["to_senior"], 950_000_000)
        self.assertEqual(r["to_subordinated"], 46_500_000)
        self.assertGreater(r["investor_profit"], 0)

    def test_single_default_keeps_principal_whole(self):
        # 무보증 1건(4,800만 원) 부도·회수 60% → 회수 980,800,000원
        pool = stage2_pool(980_800_000)
        r = settle(pool)
        self.assertEqual(r["principal_loss"], 0)
        self.assertEqual(r["shortfall_vs_claim"], 0)

    def test_three_defaults_hit_yield_not_principal(self):
        # 무보증 3건 부도 → 회수 944,400,000원. 원금은 지켜지고 수익만 줄어든다
        pool = stage2_pool(944_400_000)
        r = settle(pool)
        self.assertEqual(r["principal_loss"], 0)
        self.assertEqual(r["shortfall_vs_claim"], 9_100_000)
        self.assertLess(r["investor_profit"], 2_000_000)

    def test_loss_beyond_subordination_hits_principal(self):
        # 후순위를 넘는 손실(예: 보증 채권 대형 부도)은 원금까지 간다
        pool = stage2_pool(900_000_000)
        r = settle(pool)
        self.assertGreater(r["principal_loss"], 0)
        self.assertEqual(r["to_subordinated"], 0)

    def test_payout_per_share_reconciles(self):
        pool = stage2_pool()
        r = settle(pool)
        per_share = payout_per_share(pool, r["to_senior"])
        total = per_share * pool.shares_outstanding
        self.assertLess(abs(total - Decimal(r["to_senior"])), Decimal("0.0001") * pool.shares_outstanding)


if __name__ == "__main__":
    unittest.main(verbosity=2)
