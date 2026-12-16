module 0xcafe::effect_order_a {
    use aptos_framework::aggregator_v2::{Aggregator, create_unbounded_aggregator};

    /// Holds more delayed fields than a single resource may serialize, so writing it fails with
    /// TOO_MANY_DELAYED_FIELDS.
    struct A has key {
        aggregators: vector<Aggregator<u64>>,
    }

    public fun create(account: &signer) {
        let aggregators = vector[];
        for (i in 0..11) {
            aggregators.push_back(create_unbounded_aggregator<u64>());
        };
        move_to(account, A { aggregators });
    }

    /// Loads this module (and interns A) without writing anything.
    public entry fun touch(account: &signer) {
        assert!(!exists<A>(std::signer::address_of(account)), 1);
    }
}
