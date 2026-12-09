module 0xcafe::effect_order_b {
    use aptos_framework::aggregator_v2::{Aggregator, create_unbounded_aggregator};

    /// Holds a closure that captures an aggregator, so writing it fails with
    /// VALUE_SERIALIZATION_ERROR.
    struct B has key {
        apply: |u64|u64 has store,
    }

    public fun fetch_and_add(aggregator: Aggregator<u64>, value: u64): u64 {
        aggregator.try_add(value);
        aggregator.read()
    }

    public fun create(account: &signer) {
        let aggregator = create_unbounded_aggregator<u64>();
        let apply = |x| fetch_and_add(aggregator, x);
        move_to(account, B { apply });
    }

    /// Loads this module (and interns B) without writing anything.
    public entry fun touch(account: &signer) {
        assert!(!exists<B>(std::signer::address_of(account)), 1);
    }
}
