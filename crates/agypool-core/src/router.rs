use crate::account::Account;
use crate::config::RoutingStrategy;
use crate::quota::{ModelFamily, QuotaBucket};

/// Candidate account paired with its latest quota buckets for routing evaluation.
#[derive(Debug, Clone)]
pub struct Candidate<'a> {
    pub account: &'a Account,
    pub buckets: &'a [QuotaBucket],
}

/// Result of a routing selection, including the next round-robin cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub account_id: String,
    pub next_rr_cursor: usize,
}

/// Selects the best eligible account for a new ACP session.
#[must_use]
pub fn select_account(
    candidates: &[Candidate<'_>],
    strategy: RoutingStrategy,
    family: ModelFamily,
    model_family_aware: bool,
    rr_cursor: usize,
    now_ms: i64,
) -> Option<Selection> {
    let eligible: Vec<(usize, &Candidate<'_>)> = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| is_eligible(c, family, model_family_aware, now_ms))
        .collect();

    if eligible.is_empty() {
        return None;
    }

    match strategy {
        RoutingStrategy::RoundRobin => {
            let pick = eligible
                .iter()
                .find(|(idx, _)| *idx >= rr_cursor)
                .or_else(|| eligible.first())?;
            let next_cursor = (pick.0 + 1) % candidates.len();
            Some(Selection {
                account_id: pick.1.account.id.clone(),
                next_rr_cursor: next_cursor,
            })
        }
        RoutingStrategy::WeightedRoundRobin => {
            let total_weight: usize = eligible
                .iter()
                .map(|(_, c)| usize::try_from(c.account.weight.max(1)).unwrap_or(1))
                .sum();
            let slot = rr_cursor % total_weight.max(1);
            let mut acc_weight = 0_usize;
            let mut chosen = eligible[0];
            for entry in &eligible {
                let w = usize::try_from(entry.1.account.weight.max(1)).unwrap_or(1);
                if slot < acc_weight + w {
                    chosen = *entry;
                    break;
                }
                acc_weight += w;
            }
            Some(Selection {
                account_id: chosen.1.account.id.clone(),
                next_rr_cursor: rr_cursor.wrapping_add(1),
            })
        }
        RoutingStrategy::FillFirst => {
            let pick = eligible
                .iter()
                .min_by_key(|(idx, c)| (c.account.priority, *idx))?;
            Some(Selection {
                account_id: pick.1.account.id.clone(),
                next_rr_cursor: rr_cursor,
            })
        }
        RoutingStrategy::SoonestResetFirst => {
            let pick = eligible.iter().min_by_key(|(idx, c)| {
                let soonest = soonest_reset_ms(c.buckets, family, model_family_aware, now_ms)
                    .unwrap_or(i64::MAX);
                let rr_distance =
                    (*idx + candidates.len() - (rr_cursor % candidates.len())) % candidates.len();
                (soonest, rr_distance)
            })?;
            let next_cursor = (pick.0 + 1) % candidates.len();
            Some(Selection {
                account_id: pick.1.account.id.clone(),
                next_rr_cursor: next_cursor,
            })
        }
        RoutingStrategy::MostRemaining => {
            let pick = eligible.iter().max_by(|(idx_a, a), (idx_b, b)| {
                let rem_a = min_remaining(a.buckets, family, model_family_aware);
                let rem_b = min_remaining(b.buckets, family, model_family_aware);
                rem_a.total_cmp(&rem_b).then_with(|| idx_b.cmp(idx_a))
            })?;
            Some(Selection {
                account_id: pick.1.account.id.clone(),
                next_rr_cursor: rr_cursor,
            })
        }
    }
}

fn is_eligible(
    candidate: &Candidate<'_>,
    family: ModelFamily,
    model_family_aware: bool,
    now_ms: i64,
) -> bool {
    if !candidate.account.is_available(now_ms) {
        return false;
    }
    let family_usable = |f: ModelFamily| {
        !candidate.buckets.iter().any(|bucket| {
            let relevant = !model_family_aware || f.matches_bucket_id(&bucket.id);
            relevant && bucket.is_exhausted(now_ms)
        })
    };
    // Clients such as T3 Code pick the model only after `session/new`, so the family is usually
    // unknown at routing time. Keep the account while at least one family can still serve it.
    if model_family_aware && family == ModelFamily::Unknown {
        family_usable(ModelFamily::Gemini) || family_usable(ModelFamily::ThirdParty)
    } else {
        family_usable(family)
    }
}

fn soonest_reset_ms(
    buckets: &[QuotaBucket],
    family: ModelFamily,
    model_family_aware: bool,
    now_ms: i64,
) -> Option<i64> {
    buckets
        .iter()
        .filter(|b| !model_family_aware || family.matches_bucket_id(&b.id))
        .filter_map(|b| b.resets_at_ms.filter(|&ts| ts > now_ms))
        .min()
}

fn min_remaining(buckets: &[QuotaBucket], family: ModelFamily, model_family_aware: bool) -> f64 {
    buckets
        .iter()
        .filter(|b| !model_family_aware || family.matches_bucket_id(&b.id))
        .map(|b| b.remaining_fraction)
        .fold(1.0_f64, f64::min)
}

#[cfg(test)]
mod tests {
    use super::{Candidate, select_account};
    use crate::account::{Account, AccountStatus};
    use crate::config::RoutingStrategy;
    use crate::quota::{ModelFamily, QuotaBucket};

    fn make_account(id: &str, priority: i32) -> Account {
        Account {
            id: id.to_string(),
            label: id.to_string(),
            enabled: true,
            status: AccountStatus::Active,
            priority,
            weight: 1,
            cooldown_until_ms: None,
            last_error: None,
        }
    }

    #[test]
    fn round_robin_distributes_across_healthy_accounts() {
        let a1 = make_account("acc1", 10);
        let a2 = make_account("acc2", 20);
        let candidates = [
            Candidate {
                account: &a1,
                buckets: &[],
            },
            Candidate {
                account: &a2,
                buckets: &[],
            },
        ];

        let first = select_account(
            &candidates,
            RoutingStrategy::RoundRobin,
            ModelFamily::Gemini,
            true,
            0,
            1000,
        )
        .expect("first selection");
        assert_eq!(first.account_id, "acc1");

        let second = select_account(
            &candidates,
            RoutingStrategy::RoundRobin,
            ModelFamily::Gemini,
            true,
            first.next_rr_cursor,
            1000,
        )
        .expect("second selection");
        assert_eq!(second.account_id, "acc2");
    }

    #[test]
    fn model_family_aware_allows_3p_when_gemini_exhausted() {
        let a1 = make_account("acc1", 10);
        let buckets = [
            QuotaBucket {
                id: "gemini-5h".to_string(),
                group_name: "Gemini".to_string(),
                window_kind: "5h".to_string(),
                remaining_fraction: 0.0,
                resets_at_ms: Some(5000),
            },
            QuotaBucket {
                id: "3p-5h".to_string(),
                group_name: "Claude/GPT".to_string(),
                window_kind: "5h".to_string(),
                remaining_fraction: 0.9,
                resets_at_ms: Some(5000),
            },
        ];
        let candidates = [Candidate {
            account: &a1,
            buckets: &buckets,
        }];

        assert!(
            select_account(
                &candidates,
                RoutingStrategy::RoundRobin,
                ModelFamily::Gemini,
                true,
                0,
                1000
            )
            .is_none()
        );
        let picked = select_account(
            &candidates,
            RoutingStrategy::RoundRobin,
            ModelFamily::ThirdParty,
            true,
            0,
            1000,
        )
        .expect("3p pool should still be eligible");
        assert_eq!(picked.account_id, "acc1");
    }

    #[test]
    fn soonest_reset_first_prefers_earlier_reset() {
        let a1 = make_account("acc1", 10);
        let a2 = make_account("acc2", 20);
        let b1 = [QuotaBucket {
            id: "gemini-weekly".to_string(),
            group_name: "Gemini".to_string(),
            window_kind: "weekly".to_string(),
            remaining_fraction: 0.5,
            resets_at_ms: Some(9000),
        }];
        let b2 = [QuotaBucket {
            id: "gemini-weekly".to_string(),
            group_name: "Gemini".to_string(),
            window_kind: "weekly".to_string(),
            remaining_fraction: 0.5,
            resets_at_ms: Some(3000),
        }];
        let candidates = [
            Candidate {
                account: &a1,
                buckets: &b1,
            },
            Candidate {
                account: &a2,
                buckets: &b2,
            },
        ];

        let picked = select_account(
            &candidates,
            RoutingStrategy::SoonestResetFirst,
            ModelFamily::Gemini,
            true,
            0,
            1000,
        )
        .expect("selection");
        assert_eq!(picked.account_id, "acc2");
    }

    #[test]
    fn weighted_round_robin_respects_account_weights() {
        let mut a1 = make_account("ultra", 10);
        a1.weight = 3;
        let mut a2 = make_account("pro", 20);
        a2.weight = 1;
        let candidates = [
            Candidate {
                account: &a1,
                buckets: &[],
            },
            Candidate {
                account: &a2,
                buckets: &[],
            },
        ];

        let mut cursor = 0;
        let mut picks = Vec::new();
        for _ in 0..4 {
            let sel = select_account(
                &candidates,
                RoutingStrategy::WeightedRoundRobin,
                ModelFamily::Gemini,
                true,
                cursor,
                1000,
            )
            .expect("weighted pick");
            cursor = sel.next_rr_cursor;
            picks.push(sel.account_id);
        }
        assert_eq!(picks, vec!["ultra", "ultra", "ultra", "pro"]);
    }

    #[test]
    fn unknown_family_keeps_account_while_any_family_has_quota() {
        // T3 Code opens `session/new` without a model, so routing sees `Unknown`.
        // An account whose Claude/GPT (3p) quota is exhausted must still take new
        // sessions while its Gemini quota is fine, and vice versa.
        let a1 = make_account("acc1", 10);
        let bucket = |id: &str, remaining: f64| QuotaBucket {
            id: id.to_string(),
            group_name: String::new(),
            window_kind: "5h".to_string(),
            remaining_fraction: remaining,
            resets_at_ms: Some(5000),
        };
        let pick = |buckets: &[QuotaBucket]| {
            select_account(
                &[Candidate {
                    account: &a1,
                    buckets,
                }],
                RoutingStrategy::RoundRobin,
                ModelFamily::Unknown,
                true,
                0,
                1000,
            )
        };

        assert!(pick(&[bucket("gemini-5h", 0.8), bucket("3p-5h", 0.0)]).is_some());
        assert!(pick(&[bucket("gemini-5h", 0.0), bucket("3p-5h", 0.8)]).is_some());
        assert!(pick(&[bucket("gemini-5h", 0.0), bucket("3p-5h", 0.0)]).is_none());
    }
}
