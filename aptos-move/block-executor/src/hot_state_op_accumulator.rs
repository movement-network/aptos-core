// Copyright (c) Aptos Foundation
// SPDX-License-Identifier: Apache-2.0

use crate::counters::HOT_STATE_OP_ACCUMULATOR_COUNTER as COUNTER;
use aptos_logger::error;
use aptos_metrics_core::IntCounterHelper;
use aptos_types::{
    executable::ModulePath,
    state_store::{state_slot::StateSlot, TStateView},
    transaction::Version,
};
use std::{collections::BTreeMap, fmt::Debug, hash::Hash};

pub struct BlockHotStateOpAccumulator<'base_view, Key, BaseView> {
    first_version: Version,
    base_view: &'base_view BaseView,
    /// Keys read but never written to across the entire block that are to be made hot (or refreshed
    /// `hot_since_version` if already hot but the last refresh is far in the history) as the side
    /// effect of the block epilogue.
    ///
    /// All eligible keys are accumulated here without applying `max_promotions_per_block`. The cap
    /// is applied deterministically at materialization time (see `get_slots_to_make_hot`) rather
    /// than during accumulation: reads are fed in from a `HashSet` whose iteration order varies
    /// across processes, so capping while accumulating would let different validators retain
    /// different subsets and diverge.
    to_make_hot: BTreeMap<Key, StateSlot>,
    /// Keep track of all the keys that are written to across the whole block, these keys are made
    /// hot (or have a refreshed `hot_since_version`) immediately at the version they got changed,
    /// so no need to issue separate HotStateOps to promote them to the hot state.
    writes: hashbrown::HashSet<Key>,
    /// To prevent the block epilogue from being too heavy.
    max_promotions_per_block: usize,
    /// Cap on the summed `key_size_bytes()` of promoted keys. A read-only key can be large (e.g. a
    /// table item with a long key) and the epilogue carries each promoted key twice (payload and
    /// write set), so the count cap alone does not bound the epilogue size.
    max_promotion_bytes_per_block: usize,
    /// Every now and then refresh `hot_since_version` for hot items to prevent them from being
    /// evicted.
    refresh_interval_versions: usize,
}

impl<'base_view, Key, BaseView> BlockHotStateOpAccumulator<'base_view, Key, BaseView>
where
    Key: PartialOrd + Ord + Send + Sync + Clone + Hash + Eq + Debug + ModulePath,
    BaseView: TStateView<Key = Key>,
{
    /// TODO(HotState): make on-chain config
    const MAX_PROMOTIONS_PER_BLOCK: usize = 1024 * 10;
    /// Byte budget for promoted keys per block, matching upstream aptos-core's default
    /// (c8b51a1f5a20, `DEFAULT_MAX_PROMOTION_BYTES_PER_BLOCK`). With each key carried twice this
    /// bounds the epilogue's promotion payload to about 1 MiB. m1 has no on-chain
    /// `hot_state_config`, so this is a local const like the count cap.
    const MAX_PROMOTION_BYTES_PER_BLOCK: usize = 512 * 1024;
    /// TODO(HotState): make on-chain config
    const REFRESH_INTERVAL_VERSIONS: usize = 1_000_000;

    pub fn new(base_view: &'base_view BaseView) -> Self {
        Self::new_with_config(
            base_view,
            Self::MAX_PROMOTIONS_PER_BLOCK,
            Self::MAX_PROMOTION_BYTES_PER_BLOCK,
            Self::REFRESH_INTERVAL_VERSIONS,
        )
    }

    pub fn new_with_config(
        base_view: &'base_view BaseView,
        max_promotions_per_block: usize,
        max_promotion_bytes_per_block: usize,
        refresh_interval_versions: usize,
    ) -> Self {
        Self {
            first_version: base_view.next_version(),
            base_view,
            to_make_hot: BTreeMap::new(),
            writes: hashbrown::HashSet::new(),
            max_promotions_per_block,
            max_promotion_bytes_per_block,
            refresh_interval_versions,
        }
    }

    pub fn add_transaction<'a>(
        &mut self,
        writes: impl Iterator<Item = &'a Key>,
        read_only: impl Iterator<Item = &'a Key>,
    ) where
        Key: 'a,
    {
        for key in writes {
            if self.to_make_hot.remove(key).is_some() {
                COUNTER.inc_with(&["promotion_removed_by_write"]);
            }
            self.writes.get_or_insert_owned(key);
        }

        for key in read_only {
            if self.to_make_hot.contains_key(key) {
                continue;
            }
            if self.writes.contains(key) {
                continue;
            }
            let slot = self
                .base_view
                .get_state_slot(key)
                .expect("base_view.get_slot() failed.");
            let make_hot = match slot {
                StateSlot::ColdVacant => {
                    COUNTER.inc_with(&["vacant_new"]);
                    true
                },
                StateSlot::HotVacant { hot_since_version } => {
                    if self.should_refresh(hot_since_version) {
                        COUNTER.inc_with(&["vacant_refresh"]);
                        true
                    } else {
                        COUNTER.inc_with(&["vacant_still_hot"]);
                        false
                    }
                },
                StateSlot::ColdOccupied { .. } => {
                    COUNTER.inc_with(&["occupied_new"]);
                    true
                },
                StateSlot::HotOccupied {
                    hot_since_version, ..
                } => {
                    if self.should_refresh(hot_since_version) {
                        COUNTER.inc_with(&["occupied_refresh"]);
                        true
                    } else {
                        COUNTER.inc_with(&["occupied_still_hot"]);
                        false
                    }
                },
            };
            if make_hot {
                self.to_make_hot.insert(key.clone(), slot);
            }
        }
    }

    pub fn get_slots_to_make_hot(&self) -> BTreeMap<Key, StateSlot> {
        // Apply the per-block caps here rather than while accumulating, so the promoted subset is a
        // deterministic function of the accumulated keys and not of the (non-deterministic) order
        // in which reads were observed. `to_make_hot` is ordered by key, so walk it in key order
        // and take keys until either the count cap or the byte budget binds. A key that does not
        // fit the remaining byte budget is skipped (later, smaller keys may still fit), which every
        // process computes identically.
        let mut remaining_bytes = self.max_promotion_bytes_per_block;
        let mut result = BTreeMap::new();
        for (key, slot) in &self.to_make_hot {
            if result.len() >= self.max_promotions_per_block {
                break;
            }
            match remaining_bytes.checked_sub(key.key_size_bytes()) {
                Some(remaining) => {
                    remaining_bytes = remaining;
                    result.insert(key.clone(), slot.clone());
                },
                None => continue,
            }
        }
        let num_dropped = self.to_make_hot.len() - result.len();
        if num_dropped > 0 {
            COUNTER.inc_with_by(&["promotions_dropped_over_cap"], num_dropped as u64);
        }
        result
    }

    pub fn should_refresh(&self, hot_since_version: Version) -> bool {
        if hot_since_version >= self.first_version {
            error!("Unexpected: hot_since_version > block first version");
        }
        hot_since_version + self.refresh_interval_versions as Version >= self.first_version
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aptos_types::state_store::{
        state_slot::StateSlot, state_storage_usage::StateStorageUsage, StateViewResult,
    };

    /// Every key is reported as cold & absent, so every read-only key is eligible for promotion.
    /// This lets the tests exercise the cap in isolation from the slot classification logic.
    struct MockBaseView;

    /// Test key whose size in bytes is its payload length.
    #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    struct SizedKey(u64, usize);

    impl ModulePath for SizedKey {
        fn is_module_path(&self) -> bool {
            false
        }

        fn from_address_and_module_name(
            _address: &aptos_types::account_address::AccountAddress,
            _module_name: &move_core_types::identifier::IdentStr,
        ) -> Self {
            unimplemented!()
        }

        fn key_size_bytes(&self) -> usize {
            self.1
        }
    }

    impl TStateView for MockBaseView {
        type Key = SizedKey;

        fn get_usage(&self) -> StateViewResult<StateStorageUsage> {
            Ok(StateStorageUsage::new_untracked())
        }

        fn next_version(&self) -> Version {
            0
        }

        fn get_state_slot(&self, _state_key: &Self::Key) -> StateViewResult<StateSlot> {
            Ok(StateSlot::ColdVacant)
        }
    }

    fn keys(ids: impl IntoIterator<Item = u64>) -> Vec<SizedKey> {
        ids.into_iter().map(|i| SizedKey(i, 1)).collect()
    }

    fn ids(accu: &BlockHotStateOpAccumulator<SizedKey, MockBaseView>) -> Vec<u64> {
        accu.get_slots_to_make_hot()
            .into_keys()
            .map(|k| k.0)
            .collect()
    }

    /// Feeding the same reads in two different orders must produce the exact same promoted subset,
    /// even when the number of eligible keys exceeds the per-block cap. This is the property that
    /// keeps validators from diverging when reads arrive in a non-deterministic (HashSet) order.
    #[test]
    fn cap_selection_is_independent_of_read_order() {
        const CAP: usize = 5;
        let base_view = MockBaseView;
        let ascending = keys(0..20);
        let descending = keys((0..20).rev());

        let mut accu_asc =
            BlockHotStateOpAccumulator::new_with_config(&base_view, CAP, usize::MAX, 1_000_000);
        accu_asc.add_transaction(std::iter::empty(), ascending.iter());

        let mut accu_desc =
            BlockHotStateOpAccumulator::new_with_config(&base_view, CAP, usize::MAX, 1_000_000);
        accu_desc.add_transaction(std::iter::empty(), descending.iter());

        assert_eq!(ids(&accu_asc), ids(&accu_desc));
        // The cap retains the smallest keys deterministically.
        assert_eq!(ids(&accu_asc), vec![0, 1, 2, 3, 4]);
    }

    /// Below the caps, every eligible key is promoted.
    #[test]
    fn all_keys_promoted_when_under_cap() {
        let base_view = MockBaseView;
        let mut accu =
            BlockHotStateOpAccumulator::new_with_config(&base_view, 100, usize::MAX, 1_000_000);
        let reads = keys(0..10);
        accu.add_transaction(std::iter::empty(), reads.iter());
        assert_eq!(ids(&accu), (0..10).collect::<Vec<_>>());
    }

    /// Keys written anywhere in the block are never promoted, regardless of whether the write is
    /// seen before or after the read.
    #[test]
    fn written_keys_are_excluded() {
        let base_view = MockBaseView;
        let mut accu =
            BlockHotStateOpAccumulator::new_with_config(&base_view, 100, usize::MAX, 1_000_000);

        accu.add_transaction(std::iter::empty(), keys([1, 2, 3]).iter());
        accu.add_transaction(keys([1]).iter(), std::iter::empty());
        accu.add_transaction(keys([5]).iter(), std::iter::empty());
        accu.add_transaction(std::iter::empty(), keys([5]).iter());

        assert_eq!(ids(&accu), vec![2, 3]);
    }

    /// Large read-only keys are bounded by the byte budget even when the count cap is far away.
    #[test]
    fn promotions_bounded_by_byte_budget() {
        let base_view = MockBaseView;
        // Count cap 1000 is irrelevant; byte budget 100 with 40-byte keys fits only two.
        let mut accu =
            BlockHotStateOpAccumulator::new_with_config(&base_view, 1000, 100, 1_000_000);
        let reads: Vec<SizedKey> = (0..50).map(|i| SizedKey(i, 40)).collect();
        accu.add_transaction(std::iter::empty(), reads.iter());

        let promoted = accu.get_slots_to_make_hot();
        let total: usize = promoted.keys().map(|k| k.key_size_bytes()).sum();
        assert_eq!(promoted.len(), 2);
        assert!(total <= 100);
        assert_eq!(ids(&accu), vec![0, 1]);
    }

    /// A key too big for the remaining budget is skipped, later smaller keys still fit, and the
    /// count cap still binds when it is the tighter limit.
    #[test]
    fn byte_budget_skips_oversize_and_count_cap_still_applies() {
        let base_view = MockBaseView;
        let reads = [
            SizedKey(0, 60),
            SizedKey(1, 60),
            SizedKey(2, 10),
            SizedKey(3, 10),
        ];

        let mut accu = BlockHotStateOpAccumulator::new_with_config(&base_view, 1000, 80, 1_000_000);
        accu.add_transaction(std::iter::empty(), reads.iter());
        assert_eq!(ids(&accu), vec![0, 2, 3]);

        let mut accu = BlockHotStateOpAccumulator::new_with_config(&base_view, 1, 1000, 1_000_000);
        accu.add_transaction(std::iter::empty(), reads.iter());
        assert_eq!(ids(&accu), vec![0]);
    }
}
