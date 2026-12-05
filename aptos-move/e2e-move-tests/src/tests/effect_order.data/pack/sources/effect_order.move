module 0x1::effect_order {
    /// Writes A and B to the same account. Both fail to serialize, with different errors.
    public entry fun create_both(account: &signer) {
        0x1::effect_order_b::create(account);
        0x1::effect_order_a::create(account);
    }
}
