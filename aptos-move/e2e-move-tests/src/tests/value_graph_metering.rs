// Copyright © Aptos Foundation
// SPDX-License-Identifier: Apache-2.0

//! Flag 226 (METER_VALUE_GRAPH_TRAVERSALS) must charge the same gas in block execution, where a
//! delayed field is an opaque ID, and in simulation or view execution, where it is the plain
//! value. These tests run one signed transaction against one pre-state through the real block
//! executor and through the plain gas profiler, at a gas unit scaling factor of 1 so that the
//! fee statement's execution gas is exact.

use crate::{assert_success, tests::common, MoveHarness};
use aptos_framework::BuildOptions;
use aptos_gas_schedule::{AbstractValueSizeGasParameters, InitialGasSchedule};
use aptos_language_e2e_tests::{
    account::Account,
    executor::{ExecutorMode, FakeExecutor},
};
use aptos_package_builder::PackageBuilder;
use aptos_types::{
    delayed_fields::calculate_width_for_constant_string,
    move_utils::MemberId,
    on_chain_config::FeatureFlag,
    transaction::{
        EntryFunction, ExecutionStatus, SignedTransaction, TransactionPayload, TransactionStatus,
    },
};
use move_core_types::{account_address::AccountAddress, parser::parse_struct_tag};
use std::str::FromStr;

const TEST_SOURCE: &str = r#"
module 0xcafe::dtest {
    use std::bcs;
    use std::signer;
    use std::string;
    use std::vector;
    use aptos_std::table::{Self, Table};
    use aptos_framework::aggregator_v2::{Self, Aggregator, AggregatorSnapshot, DerivedStringSnapshot};
    use aptos_framework::object::{Self, Object};
    use std::fixed_point32::FixedPoint32;
    use std::option::Option;
    use std::string::String;
    use aptos_std::fixed_point64::FixedPoint64;

    struct Ds has key { s: DerivedStringSnapshot }
    struct DsBox has key { t: Table<u64, DerivedStringSnapshot> }
    struct ObjAddr has key { a: address }
    struct Agg64 has key { a: Aggregator<u64> }
    struct Agg128 has key { a: Aggregator<u128> }
    struct Snap64 has key { s: AggregatorSnapshot<u64> }
    struct Snap128 has key { s: AggregatorSnapshot<u128> }

    fun bytes(n: u64): vector<u8> {
        let v = vector::empty<u8>();
        let i = 0;
        while (i < n) { vector::push_back(&mut v, 97); i = i + 1; };
        v
    }

    // kind 0: a constant string of `a` bytes; otherwise `a` bytes, a u64 snapshot, `b` bytes.
    fun make(kind: u8, a: u64, b: u64): DerivedStringSnapshot {
        if (kind == 0) {
            aggregator_v2::create_derived_string(string::utf8(bytes(a)))
        } else {
            let snap = aggregator_v2::create_snapshot<u64>(12345);
            aggregator_v2::derive_string_concat(string::utf8(bytes(a)), &snap, string::utf8(bytes(b)))
        }
    }

    public entry fun init_ds(s: &signer, kind: u8, a: u64, b: u64) {
        move_to(s, Ds { s: make(kind, a, b) });
    }

    public entry fun init_box(s: &signer, kind: u8, a: u64, b: u64) {
        let t = table::new<u64, DerivedStringSnapshot>();
        table::add(&mut t, 1, make(kind, a, b));
        move_to(s, DsBox { t });
    }

    public entry fun init_obj(s: &signer, kind: u8, a: u64, b: u64) {
        let cref = object::create_object(signer::address_of(s));
        move_to(&object::generate_signer(&cref), Ds { s: make(kind, a, b) });
        move_to(s, ObjAddr { a: object::address_from_constructor_ref(&cref) });
    }

    public entry fun init_numeric(s: &signer) {
        move_to(s, Agg64 { a: aggregator_v2::create_aggregator<u64>(1000) });
        move_to(s, Agg128 { a: aggregator_v2::create_aggregator<u128>(1000) });
        move_to(s, Snap64 { s: aggregator_v2::create_snapshot<u64>(7) });
        move_to(s, Snap128 { s: aggregator_v2::create_snapshot<u128>(7) });
    }

    public entry fun noop() {}

    public entry fun load_ds(addr: address) acquires Ds {
        let _r = borrow_global<Ds>(addr);
    }

    public entry fun load_agg64(addr: address) acquires Agg64 { let _r = borrow_global<Agg64>(addr); }
    public entry fun load_agg128(addr: address) acquires Agg128 { let _r = borrow_global<Agg128>(addr); }
    public entry fun load_snap64(addr: address) acquires Snap64 { let _r = borrow_global<Snap64>(addr); }
    public entry fun load_snap128(addr: address) acquires Snap128 { let _r = borrow_global<Snap128>(addr); }

    public entry fun check_obj(addr: address) acquires ObjAddr {
        let a = borrow_global<ObjAddr>(addr).a;
        assert!(object::object_exists<Ds>(a), 1);
    }

    // The control for `check_obj`: the same loads, without the `exists_at<Ds>` native.
    public entry fun check_core(addr: address) acquires ObjAddr {
        let a = borrow_global<ObjAddr>(addr).a;
        assert!(object::is_object(a), 3);
    }

    public entry fun touch_box(addr: address) acquires DsBox {
        let _b = borrow_global<DsBox>(addr);
    }

    public entry fun load_box(addr: address) acquires DsBox {
        let b = borrow_global<DsBox>(addr);
        let _r = table::borrow(&b.t, 1);
    }

    public entry fun size_local(kind: u8, a: u64, b: u64, expected: u64) {
        let d = make(kind, a, b);
        assert!(bcs::serialized_size(&d) == expected, 2);
    }

    // The control for `size_local`: builds the same value and does not size it.
    public entry fun make_only(kind: u8, a: u64, b: u64) {
        let _d = make(kind, a, b);
    }

    struct Plain has key { x: u64 }
    struct PlainAddrs has key { v: vector<address> }
    struct DsAddrs has key { v: vector<address> }

    // `n` objects holding a `Plain`, and `n` holding a short-constant `Ds`.
    public entry fun init_cycle(s: &signer, n: u64) {
        let pa = vector::empty<address>();
        let da = vector::empty<address>();
        let i = 0;
        while (i < n) {
            let c = object::create_object(signer::address_of(s));
            move_to(&object::generate_signer(&c), Plain { x: 1 });
            vector::push_back(&mut pa, object::address_from_constructor_ref(&c));
            let c2 = object::create_object(signer::address_of(s));
            move_to(&object::generate_signer(&c2), Ds { s: make(0, 3, 0) });
            vector::push_back(&mut da, object::address_from_constructor_ref(&c2));
            i = i + 1;
        };
        move_to(s, PlainAddrs { v: pa });
        move_to(s, DsAddrs { v: da });
    }

    // exists_at, then move_from, then drop, on a cold resource each time.
    public entry fun cycle_plain(a: address) acquires PlainAddrs, Plain {
        let v = &borrow_global<PlainAddrs>(a).v;
        let i = 0;
        let n = vector::length(v);
        while (i < n) {
            let o = *vector::borrow(v, i);
            if (object::object_exists<Plain>(o)) { let Plain { x: _ } = move_from<Plain>(o); };
            i = i + 1;
        }
    }

    public entry fun loop_exists(a: address, k: u64) acquires DsAddrs {
        let v = &borrow_global<DsAddrs>(a).v;
        let i = 0;
        while (i < k) { assert!(object::object_exists<Ds>(*vector::borrow(v, i)), 1); i = i + 1; }
    }
    public entry fun loop_load(a: address, k: u64) acquires DsAddrs, Ds {
        let v = &borrow_global<DsAddrs>(a).v;
        let i = 0;
        while (i < k) {
            let o = *vector::borrow(v, i);
            assert!(object::is_object(o), 1);
            let _r = borrow_global<Ds>(o);
            i = i + 1;
        }
    }
    public entry fun loop_core(a: address, k: u64) acquires DsAddrs {
        let v = &borrow_global<DsAddrs>(a).v;
        let i = 0;
        while (i < k) { assert!(object::is_object(*vector::borrow(v, i)), 1); i = i + 1; }
    }
    public entry fun cycle_ds(a: address) acquires DsAddrs, Ds {
        let v = &borrow_global<DsAddrs>(a).v;
        let i = 0;
        let n = vector::length(v);
        while (i < n) {
            let o = *vector::borrow(v, i);
            if (object::object_exists<Ds>(o)) { let Ds { s: _ } = move_from<Ds>(o); };
            i = i + 1;
        }
    }

    fun v16(n: u64): vector<u16> {
        let v = vector::empty<u16>();
        let i = 0;
        while (i < n) { vector::push_back(&mut v, (i as u16)); i = i + 1; };
        v
    }
    fun v32(n: u64): vector<u32> {
        let v = vector::empty<u32>();
        let i = 0;
        while (i < n) { vector::push_back(&mut v, (i as u32)); i = i + 1; };
        v
    }
    fun v256(n: u64): vector<u256> {
        let v = vector::empty<u256>();
        let i = 0;
        while (i < n) { vector::push_back(&mut v, (i as u256)); i = i + 1; };
        v
    }
    public entry fun packed_size16(n: u64) { let v = v16(n); let _ = bcs::serialized_size(&v); }
    public entry fun packed_size32(n: u64) { let v = v32(n); let _ = bcs::serialized_size(&v); }
    public entry fun packed_size256(n: u64) { let v = v256(n); let _ = bcs::serialized_size(&v); }
    public entry fun packed_bytes16(n: u64) { let v = v16(n); let _ = bcs::to_bytes(&v); }
    public entry fun packed_bytes32(n: u64) { let v = v32(n); let _ = bcs::to_bytes(&v); }
    public entry fun packed_bytes256(n: u64) { let v = v256(n); let _ = bcs::to_bytes(&v); }

    // A closure value that captures one `u64`, and `serialized_size` of it. Function values
    // need the ENABLE_FUNCTION_VALUES feature.
    public fun add_two(a: u64, x: u64): u64 { a + x }
    public entry fun size_closure(c: u64) {
        let f: |u64|u64 has copy + drop + store = |x| add_two(c, x);
        let _ = bcs::serialized_size(&f);
    }
    // The control for `size_closure`: builds the closure and does not size it.
    public entry fun make_closure(c: u64) {
        let _f: |u64|u64 has copy + drop + store = |x| add_two(c, x);
    }
    // A stored closure, loaded cold: an owned closure in the loaded value.
    struct Cl has key { f: |u64|u64 has copy + drop + store }
    public entry fun init_cl(s: &signer, c: u64) {
        move_to(s, Cl { f: |x| add_two(c, x) });
    }
    public entry fun load_cl(a: address) acquires Cl { let _r = borrow_global<Cl>(a); }

    public entry fun size_stored(addr: address, expected: u64) acquires Ds {
        assert!(bcs::serialized_size(&borrow_global<Ds>(addr).s) == expected, 4);
    }

    // A general vector with derived strings directly in its slots: in block execution each slot
    // is a delayed-field ID.
    struct DsVec has key { v: vector<DerivedStringSnapshot> }

    public entry fun init_dsvec(s: &signer, k: u64) {
        let v = vector::empty<DerivedStringSnapshot>();
        let i = 0;
        while (i < k) { vector::push_back(&mut v, make(0, 3, 0)); i = i + 1; };
        move_to(s, DsVec { v });
    }

    // The common allocation after the vector has been consumed: it must fit in whatever quota
    // the consumption left.
    fun common_allocation(): vector<u8> { bytes(6000) }

    // Pops every element of the stored vector through a mutable borrow (a cold load by the
    // interpreter), drops each, then allocates.
    public entry fun consume_borrow(a: address) acquires DsVec {
        let r = borrow_global_mut<DsVec>(a);
        while (!vector::is_empty(&r.v)) { let _e = vector::pop_back(&mut r.v); };
        let _w = common_allocation();
    }

    // The same with `move_from` (a cold load by the interpreter).
    public entry fun consume_from(a: address) acquires DsVec {
        let DsVec { v } = move_from<DsVec>(a);
        while (!vector::is_empty(&v)) { let _e = vector::pop_back(&mut v); };
        vector::destroy_empty(v);
        let _w = common_allocation();
    }

    // The same vector, held by an object (`exists_at` needs one) whose address `ObjAddr` keeps.
    public entry fun init_dsvec_obj(s: &signer, k: u64) {
        let cref = object::create_object(signer::address_of(s));
        let v = vector::empty<DerivedStringSnapshot>();
        let i = 0;
        while (i < k) { vector::push_back(&mut v, make(0, 3, 0)); i = i + 1; };
        move_to(&object::generate_signer(&cref), DsVec { v });
        move_to(s, ObjAddr { a: object::address_from_constructor_ref(&cref) });
    }

    // The same consumption, with `exists_at` first, which loads the resource through the native.
    public entry fun consume_exists(a: address) acquires DsVec, ObjAddr {
        let o = borrow_global<ObjAddr>(a).a;
        assert!(object::object_exists<DsVec>(o), 1);
        let DsVec { v } = move_from<DsVec>(o);
        while (!vector::is_empty(&v)) { let _e = vector::pop_back(&mut v); };
        vector::destroy_empty(v);
        let _w = common_allocation();
    }

    // The control for `consume_exists`: the same loads, without the `exists_at` native.
    public entry fun consume_object(a: address) acquires DsVec, ObjAddr {
        let o = borrow_global<ObjAddr>(a).a;
        assert!(object::is_object(o), 3);
        let DsVec { v } = move_from<DsVec>(o);
        while (!vector::is_empty(&v)) { let _e = vector::pop_back(&mut v); };
        vector::destroy_empty(v);
        let _w = common_allocation();
    }

    // Transaction arguments that the framework's constructors build: `String` (shortcut, no Move
    // code), `Option`, `FixedPoint32`, `FixedPoint64` (Move code) and `Object<Ds>` (a cold load).
    public entry fun arg_str(_s: String) {}
    public entry fun arg_opt(_o: Option<u64>) {}
    public entry fun arg_fp32(_f: FixedPoint32) {}
    public entry fun arg_fp64(_f: FixedPoint64) {}
    public entry fun arg_str_opt(_s: String, _o: Option<u64>) {}
    public entry fun arg_obj(_o: Object<Ds>) {}
    public entry fun arg_obj_twice(_a: Object<Ds>, _b: Object<Ds>) {}
    public entry fun arg_vec_obj(_v: vector<Object<Ds>>) {}
    // The control for `arg_obj`: the same constructor, called by the body.
    public entry fun arg_ctl(a: address) { let _o = object::address_to_object<Ds>(a); }
    // An `Object<Ds>` argument, whose resource the body moves out, unpacks and drops, then a
    // common allocation.
    public entry fun consume_obj_arg(o: Object<Ds>) acquires Ds {
        let Ds { s: _ } = move_from<Ds>(object::object_address(&o));
        let _w = common_allocation();
    }
    #[view]
    public fun view_obj(_o: Object<Ds>): u64 { 1 }

    // Derived strings created in the transaction and pushed into a vector that is then dropped
    // whole, by a callee, before the common allocation.
    fun fill_and_drop(k: u64) {
        let v = vector::empty<DerivedStringSnapshot>();
        let i = 0;
        while (i < k) { vector::push_back(&mut v, make(0, 3, 0)); i = i + 1; };
    }
    public entry fun push_drop_local(k: u64) {
        fill_and_drop(k);
        let _w = common_allocation();
    }

    // The same, packed by a vector literal.
    fun pack_and_drop() {
        let _v = vector[make(0, 3, 0), make(0, 3, 0), make(0, 3, 0), make(0, 3, 0)];
    }
    public entry fun pack_drop_local() {
        pack_and_drop();
        let _w = common_allocation();
    }
}
"#;

fn entry(name: &str) -> MemberId {
    MemberId::from_str(&format!("0xcafe::dtest::{name}")).unwrap()
}

fn arg<T: serde::Serialize>(v: T) -> Vec<u8> {
    bcs::to_bytes(&v).unwrap()
}

fn set_metering(h: &mut MoveHarness, enabled: bool) {
    let flag = vec![FeatureFlag::METER_VALUE_GRAPH_TRAVERSALS];
    if enabled {
        h.enable_features(flag, vec![]);
    } else {
        h.enable_features(vec![], flag);
    }
}

/// Block execution with delayed fields (flags 36 and 41), fallback disabled, and the
/// aggregator flags of both Movement chains.
fn new_harness() -> (MoveHarness, Account) {
    let executor =
        FakeExecutor::from_head_genesis().set_executor_mode(ExecutorMode::BothComparison);
    let mut h = MoveHarness::new_with_executor(executor);
    h.executor.disable_block_executor_fallback();
    h.enable_features(
        vec![
            FeatureFlag::AGGREGATOR_V2_API,
            FeatureFlag::AGGREGATOR_V2_IS_AT_LEAST_API,
            FeatureFlag::AGGREGATOR_V2_DELAYED_FIELDS,
            FeatureFlag::CONCURRENT_TOKEN_V2,
            FeatureFlag::RESOURCE_GROUPS_SPLIT_IN_VM_CHANGE_SET,
            FeatureFlag::ENABLE_FUNCTION_VALUES,
        ],
        vec![METER_OFF],
    );

    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xcafe").unwrap());
    let mut builder = PackageBuilder::new("P");
    builder.add_source("dtest", TEST_SOURCE);
    builder.add_source("ktest", KEY_SOURCE);
    for dep in ["aptos-framework", "aptos-stdlib", "move-stdlib"] {
        let name = match dep {
            "aptos-framework" => "AptosFramework",
            "aptos-stdlib" => "AptosStdlib",
            _ => "MoveStdlib",
        };
        builder.add_local_dep(name, &common::framework_dir_path(dep).to_string_lossy());
    }
    let path = builder.write_to_temp().unwrap();
    assert_success!(h.publish_package_with_options(
        &acc,
        path.path(),
        BuildOptions::move_2().set_latest_language(),
    ));
    (h, acc)
}

const METER_OFF: FeatureFlag = FeatureFlag::METER_VALUE_GRAPH_TRAVERSALS;

/// Makes internal gas exact (scaling factor 1) and gives `u128` its own price so that a
/// `u64`/`u128` mix-up changes the result. Applied after setup.
fn exact_gas(h: &mut MoveHarness) {
    h.modify_gas_schedule(|g| {
        g.vm.txn.gas_unit_scaling_factor = 1.into();
        g.vm.txn.maximum_number_of_gas_units = 4_000_000_000u64.into();
        g.vm.misc.abs_val.u128 = 41.into();
    });
    h.max_gas_per_txn = 2_000_000_000;
}

fn run_setup(h: &mut MoveHarness, acc: &Account, name: &str, args: Vec<Vec<u8>>) {
    assert_success!(h.run_entry_function(acc, entry(name), vec![], args));
}

/// Execution gas of one signed transaction through block execution and through the plain
/// gas profiler. Neither applies its output.
fn exec_gas(h: &MoveHarness, txn: &SignedTransaction) -> (u64, u64) {
    let outputs = h.executor.execute_block(vec![txn.clone()]).unwrap();
    assert_eq!(outputs.len(), 1);
    assert_success!(outputs[0].status().to_owned());
    let block = outputs[0]
        .try_extract_fee_statement()
        .unwrap()
        .unwrap()
        .execution_gas_used();

    let (output, log) = h
        .executor
        .execute_transaction_with_gas_profiler(txn.clone())
        .unwrap();
    assert_success!(output.status().to_owned());
    let plain = output
        .try_extract_fee_statement()
        .unwrap()
        .unwrap()
        .execution_gas_used();
    // The profiler's execution plus IO equals the fee statement's at scaling 1.
    let fee = output.try_extract_fee_statement().unwrap().unwrap();
    assert_eq!(
        u64::from(log.exec_io.total),
        fee.execution_gas_used() + fee.io_gas_used()
    );
    (block, plain)
}

/// Signs a call at the account's on-chain sequence number. Unlike
/// `MoveHarness::create_entry_function`, it does not advance the harness's own counter, so
/// transactions that are measured but never applied can follow each other.
fn signed_entry(
    h: &mut MoveHarness,
    acc: &Account,
    name: &str,
    args: Vec<Vec<u8>>,
) -> SignedTransaction {
    signed_entry_in(h, acc, "dtest", name, args)
}

fn signed_entry_in(
    h: &mut MoveHarness,
    acc: &Account,
    module: &str,
    name: &str,
    args: Vec<Vec<u8>>,
) -> SignedTransaction {
    let max_gas = h.max_gas_per_txn;
    signed_entry_with_gas(h, acc, module, name, args, max_gas)
}

fn signed_entry_with_gas(
    h: &mut MoveHarness,
    acc: &Account,
    module: &str,
    name: &str,
    args: Vec<Vec<u8>>,
    max_gas: u64,
) -> SignedTransaction {
    let MemberId {
        module_id,
        member_id,
    } = MemberId::from_str(&format!("0xcafe::{module}::{name}")).unwrap();
    acc.transaction()
        .chain_id(h.executor.get_chain_id())
        .ttl(h.executor.get_block_time() + 3_600_000_000)
        .sequence_number(h.sequence_number(acc.address()))
        .max_gas_amount(max_gas)
        .gas_unit_price(h.default_gas_unit_price)
        .payload(TransactionPayload::EntryFunction(EntryFunction::new(
            module_id,
            member_id,
            vec![],
            args,
        )))
        .sign()
}

#[derive(Debug, Clone, Copy)]
struct Measured {
    block_off: u64,
    plain_off: u64,
    block_on: u64,
    plain_on: u64,
}

impl Measured {
    fn block_delta(&self) -> u64 {
        self.block_on - self.block_off
    }

    fn plain_delta(&self) -> u64 {
        self.plain_on - self.plain_off
    }
}

fn measure(h: &mut MoveHarness, acc: &Account, name: &str, args: Vec<Vec<u8>>) -> Measured {
    let txn = signed_entry(h, acc, name, args);
    set_metering(h, false);
    let (block_off, plain_off) = exec_gas(h, &txn);
    set_metering(h, true);
    let (block_on, plain_on) = exec_gas(h, &txn);
    set_metering(h, false);
    let m = Measured {
        block_off,
        plain_off,
        block_on,
        plain_on,
    };
    println!("{name}: {m:?}");
    m
}

/// `1101 + 42 x size`, the flag-226 charge for a traversal of `size` abstract value units.
fn traversal_charge(size: u64) -> u64 {
    1101 + 42 * size
}

struct Prices {
    p: AbstractValueSizeGasParameters,
}

impl Prices {
    fn new() -> Self {
        // The same schedule as `exact_gas`: u128 has its own price.
        let mut p = AbstractValueSizeGasParameters::initial();
        p.u128 = 41.into();
        Self { p }
    }

    fn u64_(&self) -> u64 {
        u64::from(self.p.u64)
    }

    fn u128_(&self) -> u64 {
        u64::from(self.p.u128)
    }

    fn struct_(&self) -> u64 {
        u64::from(self.p.struct_)
    }

    /// A derived string of the given exchanged width: two structs, two packed byte vectors
    /// and `width - 2` payload bytes.
    fn derived(&self, width: usize) -> u64 {
        2 * self.struct_()
            + 2 * u64::from(self.p.vector)
            + u64::from(self.p.per_u8_packed) * (width as u64 - 2)
    }
}

struct Case {
    name: &'static str,
    kind: u8,
    a: u64,
    b: u64,
}

impl Case {
    /// The exchanged (serialized) width of this derived string.
    fn width(&self) -> usize {
        if self.kind == 0 {
            calculate_width_for_constant_string(self.a as usize)
        } else {
            // `calculate_width_for_integer_embedded_string` for a `u64` snapshot: the string
            // reserves 20 digits for it, and the padding length takes one more byte.
            let len = (self.a + self.b) as usize + 20;
            let uleb = if len < 128 { 1 } else { 2 };
            uleb + len + 1
        }
    }
}

const CASES: [Case; 5] = [
    Case {
        name: "short_constant",
        kind: 0,
        a: 3,
        b: 0,
    },
    Case {
        name: "padded_concat",
        kind: 1,
        a: 5,
        b: 5,
    },
    Case {
        name: "constant_127",
        kind: 0,
        a: 127,
        b: 0,
    },
    Case {
        name: "constant_128",
        kind: 0,
        a: 128,
        b: 0,
    },
    Case {
        name: "wide_concat",
        kind: 1,
        a: 110,
        b: 0,
    },
];

fn assert_equal_everywhere(name: &str, m: &Measured, expected: u64) {
    assert_eq!(
        m.block_delta(),
        m.plain_delta(),
        "{name}: flag-226 charge differs between block and plain execution: {m:?}"
    );
    assert_eq!(
        m.plain_delta(),
        expected,
        "{name}: flag-226 charge is not 1101 + 42 x size: {m:?}"
    );
    // Where the legacy totals are equal, the totals with the flag on are equal too.
    assert_eq!(m.block_off, m.plain_off, "legacy totals: {m:?}");
    assert_eq!(
        m.block_on, m.plain_on,
        "{name}: flag-on totals differ: {m:?}"
    );
}

/// Cold resource load, `object::exists_at` and a table `Box<V>` of a derived string.
#[test]
fn test_derived_string_traversal_is_equal_in_block_and_plain_execution() {
    let prices = Prices::new();
    for case in &CASES {
        let (mut h, _) = new_harness();
        let acc = h.new_account_at(AccountAddress::from_hex_literal("0xbeef").unwrap());
        let init_args = vec![arg(case.kind), arg(case.a), arg(case.b)];
        run_setup(&mut h, &acc, "init_ds", init_args.clone());
        run_setup(&mut h, &acc, "init_box", init_args.clone());
        run_setup(&mut h, &acc, "init_obj", init_args);
        exact_gas(&mut h);

        let addr = vec![arg(acc.address())];
        let width = case.width();
        let derived = prices.derived(width);
        let control = measure(&mut h, &acc, "noop", vec![]);
        assert_eq!(control.block_delta(), control.plain_delta());
        let base = control.plain_delta();

        // A cold resource load: Ds { s: DerivedStringSnapshot }.
        let mut m = measure(&mut h, &acc, "load_ds", addr.clone());
        m.block_on -= base;
        m.plain_on -= base;
        assert_equal_everywhere(
            &format!("{} load_ds", case.name),
            &m,
            traversal_charge(prices.struct_() + derived),
        );

        // object::exists_at<Ds>: matched against the same loads without the native.
        let obj = measure(&mut h, &acc, "check_obj", addr.clone());
        let ctl = measure(&mut h, &acc, "check_core", addr.clone());
        assert_eq!(
            obj.block_delta() - ctl.block_delta(),
            obj.plain_delta() - ctl.plain_delta()
        );
        assert_eq!(
            obj.plain_delta() - ctl.plain_delta(),
            traversal_charge(prices.struct_() + derived),
            "{} exists_at",
            case.name
        );
        assert_eq!(obj.block_off, obj.plain_off, "legacy totals: {obj:?}");
        assert_eq!(
            obj.block_on, obj.plain_on,
            "{} exists_at: {obj:?}",
            case.name
        );

        // A table Box<DerivedStringSnapshot>, matched against touching the table's owner.
        let boxed = measure(&mut h, &acc, "load_box", addr.clone());
        let touch = measure(&mut h, &acc, "touch_box", addr.clone());
        assert_eq!(
            boxed.block_delta() - touch.block_delta(),
            boxed.plain_delta() - touch.plain_delta()
        );
        assert_eq!(boxed.block_off, boxed.plain_off, "legacy totals: {boxed:?}");
        assert_eq!(
            boxed.block_on, boxed.plain_on,
            "{} table: {boxed:?}",
            case.name
        );
        assert_eq!(
            boxed.plain_delta() - touch.plain_delta(),
            traversal_charge(prices.struct_() + derived) + TABLE_KEY_CHARGE,
            "{} table",
            case.name
        );
    }
}

/// What a table operation adds for its `u64` key under flag 226: the traversal of one `u64`.
const TABLE_KEY_CHARGE: u64 = 1101 + 42 * 40;

/// `bcs::serialized_size` of a derived string, local and stored.
#[test]
fn test_serialized_size_of_derived_string_is_equal_in_block_and_plain_execution() {
    let prices = Prices::new();
    for case in &CASES {
        let (mut h, _) = new_harness();
        let acc = h.new_account_at(AccountAddress::from_hex_literal("0xbeef").unwrap());
        run_setup(&mut h, &acc, "init_ds", vec![
            arg(case.kind),
            arg(case.a),
            arg(case.b),
        ]);
        exact_gas(&mut h);
        let width = case.width();
        let expected_bytes = width as u64;
        let derived = prices.derived(width);

        // A local value, matched against building it without sizing it. `serialized_size`
        // also pays the traversal of a reference to the value: the value is a struct in
        // simulation and an ID in block execution.
        let sized = measure(&mut h, &acc, "size_local", vec![
            arg(case.kind),
            arg(case.a),
            arg(case.b),
            arg(expected_bytes),
        ]);
        let made = measure(&mut h, &acc, "make_only", vec![
            arg(case.kind),
            arg(case.a),
            arg(case.b),
        ]);
        assert_eq!(
            sized.block_off, sized.plain_off,
            "legacy totals: {:?}",
            sized
        );
        assert_eq!(sized.block_on, sized.plain_on, "{}: {sized:?}", case.name);
        assert_eq!(sized.block_delta(), sized.plain_delta());
        assert_eq!(
            sized.plain_delta() - made.plain_delta(),
            traversal_charge(derived),
            "{} size_local",
            case.name
        );

        // A stored value: the load is charged too.
        let stored = measure(&mut h, &acc, "size_stored", vec![
            arg(acc.address()),
            arg(expected_bytes),
        ]);
        assert_eq!(
            stored.block_off, stored.plain_off,
            "legacy totals: {stored:?}"
        );
        assert_eq!(stored.block_delta(), stored.plain_delta(), "{}", case.name);
        assert_eq!(
            stored.block_on, stored.plain_on,
            "{}: {stored:?}",
            case.name
        );
        assert_eq!(
            stored.plain_delta() - made.plain_delta(),
            traversal_charge(derived) + traversal_charge(prices.struct_() + derived),
            "{} size_stored",
            case.name
        );
    }
}

/// A closure that captures a `u64`, behind a reference (`bcs::serialized_size`) and owned in a
/// loaded resource: a closure has no delayed-field form, so both executors price it identically,
/// as one struct (the closure node) and its captured value.
#[test]
fn test_closure_traversal_is_equal_in_block_and_plain_execution() {
    let prices = Prices::new();
    let (mut h, _) = new_harness();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xbeef").unwrap());
    exact_gas(&mut h);
    let sized = measure(&mut h, &acc, "size_closure", vec![arg(7u64)]);
    let made = measure(&mut h, &acc, "make_closure", vec![arg(7u64)]);
    assert_eq!(sized.block_off, sized.plain_off);
    assert_eq!(sized.block_on, sized.plain_on);
    assert_eq!(sized.block_delta(), sized.plain_delta());
    assert_eq!(
        sized.plain_delta() - made.plain_delta(),
        traversal_charge(prices.struct_() + prices.u64_()),
        "closure behind a reference"
    );

    // An owned closure: the loaded resource is a struct holding the closure.
    run_setup(&mut h, &acc, "init_cl", vec![arg(7u64)]);
    exact_gas(&mut h);
    let base = measure(&mut h, &acc, "noop", vec![]).plain_delta();
    let mut loaded = measure(&mut h, &acc, "load_cl", vec![arg(acc.address())]);
    loaded.block_on -= base;
    loaded.plain_on -= base;
    assert_equal_everywhere(
        "load_cl",
        &loaded,
        traversal_charge(2 * prices.struct_() + prices.u64_()),
    );
}

/// Numeric aggregators and snapshots: an ID prices like the integer it stands for, with
/// `u128` priced differently from `u64`.
#[test]
fn test_numeric_delayed_fields_traversal_is_equal_in_block_and_plain_execution() {
    let prices = Prices::new();
    assert_ne!(prices.u64_(), prices.u128_());
    let (mut h, _) = new_harness();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xbeef").unwrap());
    run_setup(&mut h, &acc, "init_numeric", vec![]);
    exact_gas(&mut h);
    let addr = vec![arg(acc.address())];
    let base = measure(&mut h, &acc, "noop", vec![]).plain_delta();

    for (name, units) in [
        // Aggregator { value, max_value }.
        (
            "load_agg64",
            prices.struct_() + 2 * prices.u64_() + prices.struct_(),
        ),
        (
            "load_agg128",
            prices.struct_() + prices.u128_() + prices.u128_() + prices.struct_(),
        ),
        // AggregatorSnapshot { value }.
        (
            "load_snap64",
            prices.struct_() + prices.u64_() + prices.struct_(),
        ),
        (
            "load_snap128",
            prices.struct_() + prices.u128_() + prices.struct_(),
        ),
    ] {
        let mut m = measure(&mut h, &acc, name, addr.clone());
        m.block_on -= base;
        m.plain_on -= base;
        assert_equal_everywhere(name, &m, traversal_charge(units));
    }
}

const KEY_SOURCE: &str = r#"
module 0xcafe::ktest {
    use aptos_std::table::{Self, Table};

    // The two keys serialize to the same eight bytes; `K2` has one more struct around them.
    struct K1 has copy, drop, store { x: u64 }
    struct K2 has copy, drop, store { k: K1 }

    struct T0 has key { t: Table<u64, u64> }
    struct T1 has key { t: Table<K1, u64> }
    struct T2 has key { t: Table<K2, u64> }

    public entry fun init(s: &signer) {
        let t0 = table::new<u64, u64>();
        table::add(&mut t0, 1, 10);
        move_to(s, T0 { t: t0 });
        let t1 = table::new<K1, u64>();
        table::add(&mut t1, K1 { x: 1 }, 10);
        move_to(s, T1 { t: t1 });
        let t2 = table::new<K2, u64>();
        table::add(&mut t2, K2 { k: K1 { x: 1 } }, 10);
        move_to(s, T2 { t: t2 });
    }

    // The control: the same resource loads as every operation below, and nothing else.
    public entry fun touch(a: address) acquires T0, T1, T2 {
        let _a = borrow_global_mut<T0>(a);
        let _b = borrow_global_mut<T1>(a);
        let _c = borrow_global_mut<T2>(a);
    }

    // Operations on the u64-, K1- and K2-keyed table; `n` selects the key (1 is present).
    public entry fun add0(a: address, n: u64) acquires T0, T1, T2 {
        let _b = borrow_global_mut<T1>(a); let _c = borrow_global_mut<T2>(a);
        table::add(&mut borrow_global_mut<T0>(a).t, n, 5);
    }
    public entry fun add1(a: address, n: u64) acquires T0, T1, T2 {
        let _b = borrow_global_mut<T0>(a); let _c = borrow_global_mut<T2>(a);
        table::add(&mut borrow_global_mut<T1>(a).t, K1 { x: n }, 5);
    }
    public entry fun add2(a: address, n: u64) acquires T0, T1, T2 {
        let _b = borrow_global_mut<T0>(a); let _c = borrow_global_mut<T1>(a);
        table::add(&mut borrow_global_mut<T2>(a).t, K2 { k: K1 { x: n } }, 5);
    }

    public entry fun borrow0(a: address, n: u64) acquires T0, T1, T2 {
        let _b = borrow_global_mut<T1>(a); let _c = borrow_global_mut<T2>(a);
        let _v = *table::borrow(&borrow_global<T0>(a).t, n);
    }
    public entry fun borrow1(a: address, n: u64) acquires T0, T1, T2 {
        let _b = borrow_global_mut<T0>(a); let _c = borrow_global_mut<T2>(a);
        let _v = *table::borrow(&borrow_global<T1>(a).t, K1 { x: n });
    }
    public entry fun borrow2(a: address, n: u64) acquires T0, T1, T2 {
        let _b = borrow_global_mut<T0>(a); let _c = borrow_global_mut<T1>(a);
        let _v = *table::borrow(&borrow_global<T2>(a).t, K2 { k: K1 { x: n } });
    }

    public entry fun borrow_mut1(a: address, n: u64) acquires T0, T1, T2 {
        let _b = borrow_global_mut<T0>(a); let _c = borrow_global_mut<T2>(a);
        *table::borrow_mut(&mut borrow_global_mut<T1>(a).t, K1 { x: n }) = 7;
    }
    public entry fun borrow_mut2(a: address, n: u64) acquires T0, T1, T2 {
        let _b = borrow_global_mut<T0>(a); let _c = borrow_global_mut<T1>(a);
        *table::borrow_mut(&mut borrow_global_mut<T2>(a).t, K2 { k: K1 { x: n } }) = 7;
    }

    public entry fun contains1(a: address, n: u64) acquires T0, T1, T2 {
        let _b = borrow_global_mut<T0>(a); let _c = borrow_global_mut<T2>(a);
        let _v = table::contains(&borrow_global<T1>(a).t, K1 { x: n });
    }
    public entry fun contains2(a: address, n: u64) acquires T0, T1, T2 {
        let _b = borrow_global_mut<T0>(a); let _c = borrow_global_mut<T1>(a);
        let _v = table::contains(&borrow_global<T2>(a).t, K2 { k: K1 { x: n } });
    }

    public entry fun remove1(a: address, n: u64) acquires T0, T1, T2 {
        let _b = borrow_global_mut<T0>(a); let _c = borrow_global_mut<T2>(a);
        let _v = table::remove(&mut borrow_global_mut<T1>(a).t, K1 { x: n });
    }
    public entry fun remove2(a: address, n: u64) acquires T0, T1, T2 {
        let _b = borrow_global_mut<T0>(a); let _c = borrow_global_mut<T1>(a);
        let _v = table::remove(&mut borrow_global_mut<T2>(a).t, K2 { k: K1 { x: n } });
    }

    // A table whose value type has a short type tag but 2^10 leaves in its layout, which is
    // over the layout size limit: the first operation cannot build its layouts.
    struct P<T> has store, copy, drop { a: T, b: T }
    struct BigT has key { t: Table<u64, P<P<P<P<P<P<P<P<P<P<u64>>>>>>>>>>> }
    fun mk<T: copy + drop + store>(t: T): P<T> { P { a: copy t, b: t } }

    public entry fun init_big(s: &signer) {
        move_to(s, BigT { t: table::new<u64, P<P<P<P<P<P<P<P<P<P<u64>>>>>>>>>>>() });
    }
    public entry fun big_touch(a: address) acquires BigT {
        let _b = borrow_global_mut<BigT>(a);
    }
    public entry fun big_add(a: address) acquires BigT {
        table::add(&mut borrow_global_mut<BigT>(a).t, 1, mk(mk(mk(mk(mk(mk(mk(mk(mk(mk(0u64)))))))))));
    }
    public entry fun big_borrow(a: address) acquires BigT {
        let _v = table::borrow(&borrow_global<BigT>(a).t, 1);
    }
    public entry fun big_contains(a: address) acquires BigT {
        let _v = table::contains(&borrow_global<BigT>(a).t, 1);
    }
    public entry fun big_remove(a: address) acquires BigT {
        let _v = table::remove(&mut borrow_global_mut<BigT>(a).t, 1);
    }

    // The same key twice in one transaction: the second access loads no value, and its key is
    // serialized, and charged, again.
    public entry fun borrow_twice1(a: address, n: u64) acquires T0, T1, T2 {
        let _b = borrow_global_mut<T0>(a); let _c = borrow_global_mut<T2>(a);
        let t = &borrow_global<T1>(a).t;
        let _v = *table::borrow(t, K1 { x: n });
        let _w = *table::borrow(t, K1 { x: n });
    }
    public entry fun borrow_twice2(a: address, n: u64) acquires T0, T1, T2 {
        let _b = borrow_global_mut<T0>(a); let _c = borrow_global_mut<T1>(a);
        let t = &borrow_global<T2>(a).t;
        let _v = *table::borrow(t, K2 { k: K1 { x: n } });
        let _w = *table::borrow(t, K2 { k: K1 { x: n } });
    }
}
"#;

/// Gas of one call that may abort, through both executors: the same status in both, the gas
/// of each. A failed call that stays in the block still pays for what it ran.
fn exec_gas_any(h: &MoveHarness, txn: &SignedTransaction) -> (u64, u64, String) {
    let outputs = h.executor.execute_block(vec![txn.clone()]).unwrap();
    let block_status = format!("{:?}", outputs[0].status());
    let block = outputs[0]
        .try_extract_fee_statement()
        .unwrap()
        .unwrap()
        .execution_gas_used();
    let (output, _) = h
        .executor
        .execute_transaction_with_gas_profiler(txn.clone())
        .unwrap();
    let plain_status = format!("{:?}", output.status());
    assert_eq!(block_status, plain_status);
    let plain = output
        .try_extract_fee_statement()
        .unwrap()
        .unwrap()
        .execution_gas_used();
    (block, plain, block_status)
}

/// Flag on minus flag off for one call, asserting both executors agree.
fn key_delta(h: &mut MoveHarness, acc: &Account, name: &str, args: Vec<Vec<u8>>) -> (u64, String) {
    let txn = signed_entry_in(h, acc, "ktest", name, args);
    set_metering(h, false);
    let (block_off, plain_off, status_off) = exec_gas_any(h, &txn);
    set_metering(h, true);
    let (block_on, plain_on, status_on) = exec_gas_any(h, &txn);
    set_metering(h, false);
    assert_eq!(status_off, status_on, "{name}");
    assert_eq!(block_off, plain_off, "{name}");
    assert_eq!(block_on, plain_on, "{name}");
    println!("{name}: status={status_on} delta={}", plain_on - plain_off);
    (plain_on - plain_off, status_on)
}

/// Every table native that serializes a key pays the traversal of that key once under flag
/// 226: once the table handle and the layouts are resolved and immediately before the key is
/// serialized, whether the key is cached or not, present or absent, a duplicate or fresh. Keys of equal serialized length that differ in
/// shape pay differently. A value is charged only when it is actually loaded.
#[test]
fn test_table_key_traversal() {
    let prices = Prices::new();
    // A `Box<u64>`: one struct and a u64. The keys: u64; K1 { x }; K2 { k: K1 { x } }.
    let value = traversal_charge(prices.struct_() + prices.u64_());
    let key = |depth: u64| traversal_charge(depth * prices.struct_() + prices.u64_());
    let (mut h, _) = new_harness();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xbeef").unwrap());
    assert_success!(h.run_entry_function(&acc, ktest("init"), vec![], vec![]));
    exact_gas(&mut h);
    let a = arg(acc.address());

    // Every operation loads the same three resources, which flag 226 charges too. `touch` is
    // those loads and nothing else, so what an operation adds over it is the table charge.
    let (touch, _) = key_delta(&mut h, &acc, "touch", vec![a.clone()]);
    assert!(touch > 0);
    let delta = |h: &mut MoveHarness, name: &str, n: u64| {
        let (d, status) = key_delta(h, &acc, name, vec![a.clone(), arg(n)]);
        (d - touch, status)
    };

    // Fresh key: the key, no value (nothing is loaded for an absent entry).
    let (d, st) = delta(&mut h, "add0", 2);
    assert_eq!((d, st.contains("Success")), (key(0), true));
    let (d, _) = delta(&mut h, "add1", 2);
    assert_eq!(d, key(1));
    let (d, _) = delta(&mut h, "add2", 2);
    assert_eq!(d, key(2));
    // Same serialized length, different shape, different charge.
    assert!(key(2) > key(1) && key(1) > key(0));

    // Duplicate add: the key and the loaded value, then the abort.
    let (d, st) = delta(&mut h, "add1", 1);
    assert!(
        st.contains("ALREADY_EXISTS") || st.contains("Abort"),
        "{st}"
    );
    assert_eq!(d, key(1) + value);

    // Present key, cold: key and value, for borrow, borrow_mut, contains and remove.
    let (d, _) = delta(&mut h, "borrow0", 1);
    assert_eq!(d, key(0) + value);
    for (name, depth) in [
        ("borrow1", 1),
        ("borrow2", 2),
        ("borrow_mut1", 1),
        ("borrow_mut2", 2),
        ("contains1", 1),
        ("contains2", 2),
        ("remove1", 1),
        ("remove2", 2),
    ] {
        let (d, _) = delta(&mut h, name, 1);
        assert_eq!(d, key(depth) + value, "{name}");
    }

    // Absent key: the key, no value, and for borrow and remove the abort that follows.
    for (name, depth) in [("contains1", 1), ("contains2", 2)] {
        let (d, _) = delta(&mut h, name, 9);
        assert_eq!(d, key(depth), "{name} absent");
    }
    for (name, depth) in [
        ("borrow1", 1),
        ("remove1", 1),
        ("borrow2", 2),
        ("remove2", 2),
    ] {
        let (d, st) = delta(&mut h, name, 9);
        assert!(!st.contains("Success"), "{name} absent: {st}");
        assert_eq!(d, key(depth), "{name} absent");
    }

    // The same key twice: the value is loaded once, the key is paid each time.
    for (name, depth) in [("borrow_twice1", 1), ("borrow_twice2", 2)] {
        let (d, _) = delta(&mut h, name, 1);
        assert_eq!(d, 2 * key(depth) + value, "{name}");
    }
}

/// A table operation that fails while building its table's layouts never serializes its key,
/// so it pays no key charge: what it adds under the flag is exactly what loading the resource
/// that holds the table adds. Measured in block execution only: the plain gas profiler cannot
/// account for a native that fails after it charged and panics on these calls.
#[test]
fn test_table_key_is_not_charged_when_the_layout_cannot_be_built() {
    let (mut h, _) = new_harness();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xbeef").unwrap());
    assert_success!(h.run_entry_function(&acc, ktest("init_big"), vec![], vec![]));
    exact_gas(&mut h);
    let a = vec![arg(acc.address())];
    let mut block_delta = |name: &str| {
        let txn = signed_entry_in(&mut h, &acc, "ktest", name, a.clone());
        set_metering(&mut h, false);
        let off = h
            .executor
            .execute_block(vec![txn.clone()])
            .unwrap()
            .remove(0);
        set_metering(&mut h, true);
        let on = h.executor.execute_block(vec![txn]).unwrap().remove(0);
        set_metering(&mut h, false);
        let gas = |o: &aptos_types::transaction::TransactionOutput| {
            o.try_extract_fee_statement()
                .unwrap()
                .unwrap()
                .execution_gas_used()
        };
        assert_eq!(off.status(), on.status(), "{name}");
        (gas(&on) - gas(&off), format!("{:?}", on.status()))
    };
    let (touch, status) = block_delta("big_touch");
    assert!(status.contains("Success"), "{status}");
    for name in ["big_add", "big_borrow", "big_contains", "big_remove"] {
        let (delta, status) = block_delta(name);
        assert!(!status.contains("Success"), "{name}: {status}");
        assert!(status.contains("TOO_MANY_TYPE_NODES"), "{name}: {status}");
        assert_eq!(
            delta, touch,
            "{name}: a key that is not serialized is not charged"
        );
    }
}

fn ktest(name: &str) -> MemberId {
    MemberId::from_str(&format!("0xcafe::ktest::{name}")).unwrap()
}

/// `vector<u16>`, `vector<u32>` and `vector<u256>` are priced at their packed rates by both
/// BCS natives, empty and not, and the same in both executors. The flag adds nothing else to
/// these calls, so the flag-on delta is exactly the traversal charge.
#[test]
fn test_packed_vector_traversal_charge() {
    let prices = Prices::new();
    let vector = u64::from(prices.p.vector);
    let (mut h, _) = new_harness();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xbeef").unwrap());
    exact_gas(&mut h);
    for n in [0u64, 1, 7] {
        for (suffix, per_element) in [
            ("16", u64::from(prices.p.per_u16_packed)),
            ("32", u64::from(prices.p.per_u32_packed)),
            ("256", u64::from(prices.p.per_u256_packed)),
        ] {
            for native in ["packed_size", "packed_bytes"] {
                let name = format!("{native}{suffix}");
                let m = measure(&mut h, &acc, &name, vec![arg(n)]);
                assert_equal_everywhere(
                    &format!("{name}({n})"),
                    &m,
                    traversal_charge(vector + per_element * n),
                );
            }
        }
    }
}

/// Whether `txn` succeeds in block execution (`plain == false`) or in the plain profiler path
/// when the memory quota is `quota`.
fn succeeds_with_quota(
    h: &mut MoveHarness,
    txn: &SignedTransaction,
    quota: u64,
    plain: bool,
) -> bool {
    h.modify_gas_schedule(|g| g.vm.txn.memory_quota = quota.into());
    let status = if plain {
        // The gas profiler cannot account for a native that fails after charging (a heap quota
        // failure inside `exists_at`) and panics with its consistency message when it finishes.
        // That is a failure here. Any other panic is not, and fails the test.
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            h.executor
                .execute_transaction_with_gas_profiler(txn.clone())
                .unwrap()
                .0
                .status()
                .clone()
        }));
        match run {
            Ok(status) => status,
            Err(payload) => {
                let message = payload
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| payload.downcast_ref::<&'static str>().copied());
                if message.is_some_and(|m| m.contains("Execution & IO costs do not add up")) {
                    return false;
                }
                std::panic::resume_unwind(payload)
            },
        }
    } else {
        h.executor.execute_block(vec![txn.clone()]).unwrap()[0]
            .status()
            .clone()
    };
    matches!(status, TransactionStatus::Keep(ExecutionStatus::Success))
}

/// The smallest memory quota with which `txn` succeeds.
fn min_quota(h: &mut MoveHarness, txn: &SignedTransaction, plain: bool) -> u64 {
    let (mut lo, mut hi) = (0u64, 2_000_000u64);
    assert!(succeeds_with_quota(h, txn, hi, plain));
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        if succeeds_with_quota(h, txn, mid, plain) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi
}

/// Under flag 226 `object::exists_at` debits the heap quota exactly as the interpreter's cold
/// load of the same resource does (the legacy heap size), in each executor, and the debit is
/// not zero. It is the same debit that `move_from` and the drop credit back. The quota that a
/// call needs is measured as the smallest `memory_quota` it succeeds with.
#[test]
fn test_exists_at_heap_debit_equals_a_cold_load() {
    let (mut h, _) = new_harness();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xbeef").unwrap());
    run_setup(&mut h, &acc, "init_cycle", vec![arg(12u64)]);
    // `FixMemoryUsageTracking`, which makes natives debit the quota, starts at on-chain time
    // 1 AM on 1970-01-01 in tests, and is active on both Movement chains.
    h.new_epoch();
    exact_gas(&mut h);
    set_metering(&mut h, true);
    let mut debits = vec![];
    for plain in [false, true] {
        let mut per_object = vec![];
        for k in [4u64, 12] {
            let args = vec![arg(acc.address()), arg(k)];
            let exists = signed_entry(&mut h, &acc, "loop_exists", args.clone());
            let load = signed_entry(&mut h, &acc, "loop_load", args.clone());
            let core = signed_entry(&mut h, &acc, "loop_core", args);
            let (exists, load, core) = (
                min_quota(&mut h, &exists, plain),
                min_quota(&mut h, &load, plain),
                min_quota(&mut h, &core, plain),
            );
            println!("plain={plain} k={k}: exists_at {exists} borrow_global {load} control {core}");
            assert!(
                exists > core,
                "exists_at must debit the heap quota under the flag"
            );
            assert_eq!(exists, load, "plain={plain} k={k}");
            per_object.push(exists - core);
        }
        // The debit grows with the number of cold loads.
        assert!(per_object[1] > per_object[0]);
        debits.push(per_object[1]);
    }
    // The legacy heap size of an ID is below that of the plain string: plain execution is the
    // stricter side, as for every other load.
    assert!(debits[0] < debits[1]);
}

/// A loop of `exists_at` (cold each time), `move_from` and drop needs the same quota in both
/// executors for a resource without delayed fields, and never more in block execution for one
/// with a derived string. A debit that the later credit does not match would leak quota in
/// block execution only.
#[test]
fn test_exists_at_move_from_cycle_does_not_leak_quota() {
    let (mut h, _) = new_harness();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xbeef").unwrap());
    run_setup(&mut h, &acc, "init_cycle", vec![arg(12u64)]);
    h.new_epoch();
    exact_gas(&mut h);
    set_metering(&mut h, true);
    let addr = vec![arg(acc.address())];
    let plain_cycle = signed_entry(&mut h, &acc, "cycle_plain", addr.clone());
    let ds_cycle = signed_entry(&mut h, &acc, "cycle_ds", addr);
    let block = min_quota(&mut h, &plain_cycle, false);
    let plain = min_quota(&mut h, &plain_cycle, true);
    println!("cycle_plain: block {block} plain {plain}");
    assert_eq!(block, plain);
    let block = min_quota(&mut h, &ds_cycle, false);
    let plain = min_quota(&mut h, &ds_cycle, true);
    println!("cycle_ds: block {block} plain {plain}");
    assert!(block <= plain);
}

/// A resource holding a `vector<DerivedStringSnapshot>` is loaded cold, consumed element by
/// element and dropped, and then a common allocation is made. In block execution each element
/// is a delayed-field ID, in plain execution a struct; the quota that the whole sequence needs
/// must not be larger in block execution than in plain execution, for either route that loads
/// the resource (an interpreter load, and `exists_at` first).
///
/// Before the vector hooks of the memory tracker sized an ID like the whole-value walks do,
/// block execution kept 32 units of quota debt per element: the load debited 40 for the ID and
/// `VecPopBack` credited its packed size, 8, while plain execution credited 40 and then 140 on
/// the drop of the popped struct.
///
/// A delayed-field ID in a general vector was the only slot that the vector hooks priced
/// differently from the whole-value walks. A stored `vector<u64>` is a `VecU64`, whose walk
/// charges 8 per element, the same as its packed price, so it has no such gap and needs no
/// control here.
#[test]
fn test_consuming_a_stored_vector_of_derived_strings_does_not_leave_block_with_less_quota() {
    let (mut h, _) = new_harness();
    let mut accounts = vec![];
    for (i, k) in [1u64, 4].into_iter().enumerate() {
        let acc = h.new_account_at(AccountAddress::from_hex_literal(&format!("0xbee{i}")).unwrap());
        run_setup(&mut h, &acc, "init_dsvec", vec![arg(k)]);
        let holder =
            h.new_account_at(AccountAddress::from_hex_literal(&format!("0xbed{i}")).unwrap());
        run_setup(&mut h, &holder, "init_dsvec_obj", vec![arg(k)]);
        accounts.push((k, acc, holder));
    }
    h.new_epoch();
    exact_gas(&mut h);
    set_metering(&mut h, true);
    let mut seen = vec![];
    let mut violations = vec![];
    for (k, acc, holder) in accounts {
        for route in [
            "consume_borrow",
            "consume_from",
            "consume_exists",
            "consume_object",
        ] {
            let on = if route.ends_with("exists") || route.ends_with("object") {
                &holder
            } else {
                &acc
            };
            let txn = signed_entry(&mut h, on, route, vec![arg(on.address())]);
            let block = min_quota(&mut h, &txn, false);
            let plain = min_quota(&mut h, &txn, true);
            println!("k={k} {route}: block {block} plain {plain}");
            if block > plain {
                violations.push(format!("k={k} {route}: block {block} > plain {plain}"));
            }
            seen.push((k, route, block, plain));
        }
    }
    assert!(violations.is_empty(), "{violations:#?}");
    // With the fix an ID leaves no quota debt, so what a route needs does not depend on the
    // number of elements, in either executor.
    for route in 0..4 {
        let (small, large) = (seen[route], seen[4 + route]);
        assert_eq!(small.2, large.2, "{}", small.1);
        assert_eq!(small.3, large.3, "{}", small.1);
    }
}

/// A vector of derived strings that is created in the transaction (pushed one by one, or packed
/// by a vector literal) and dropped whole, followed by a common allocation. With the flag on,
/// block and plain execution need the same quota.
///
/// Push and pop (or pack and unpack) of the same elements cancel at any slot price, so they
/// cannot tell a wrong price from a right one. This does not: the drop of the whole vector
/// credits the whole-walk price of each slot. Before the vector hooks priced an ID like the
/// whole walks, block execution minted 32 units of quota per element, so that it needed less
/// than plain execution.
///
/// With the flag off the old prices stay: block needs exactly 32 units per element less.
///
/// A non-empty `VecUnpack` is not exercised: the Move compiler emits `VecUnpack` only for
/// `vector::destroy_empty` (zero elements), so no Move source reaches it. It sizes its slots
/// with the same function as the other three hooks, which the unit test of that function covers.
#[test]
fn test_dropping_a_local_vector_of_derived_strings_needs_the_same_quota_in_both_executors() {
    let (mut h, _) = new_harness();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xbee9").unwrap());
    h.new_epoch();
    exact_gas(&mut h);
    let calls = [
        ("push_drop_local", vec![arg(1u64)], 1u64),
        ("push_drop_local", vec![arg(4u64)], 4),
        ("pack_drop_local", vec![], 4),
    ];
    let mut violations = vec![];
    let mut legacy = vec![];
    for on in [true, false] {
        set_metering(&mut h, on);
        for (name, args, elements) in &calls {
            let txn = signed_entry(&mut h, &acc, name, args.clone());
            let block = min_quota(&mut h, &txn, false);
            let plain = min_quota(&mut h, &txn, true);
            println!("flag on={on} {name} ({elements}): block {block} plain {plain}");
            if on && block != plain {
                violations.push(format!("{name}: block {block} plain {plain}"));
            }
            if !on {
                legacy.push((*name, *elements, block, plain));
            }
        }
    }
    assert!(violations.is_empty(), "{violations:#?}");
    // Flag off: unchanged. Block mints 32 units of quota per dropped element.
    for (name, elements, block, plain) in legacy {
        assert_eq!(block + 32 * elements, plain, "{name}");
    }
}

/// The address of the object that `init_obj` created, kept in `ObjAddr` under `acc`.
fn object_of(h: &MoveHarness, acc: &Account) -> AccountAddress {
    #[derive(serde::Deserialize)]
    struct ObjAddr {
        a: AccountAddress,
    }
    h.read_resource::<ObjAddr>(
        acc.address(),
        parse_struct_tag("0xcafe::dtest::ObjAddr").unwrap(),
    )
    .unwrap()
    .a
}

/// Execution plus IO gas of one signed transaction through block execution and through the
/// plain gas profiler (which checks that its events add up to the meter's total when it
/// finishes). Neither applies its output.
fn exec_io_gas(h: &MoveHarness, txn: &SignedTransaction) -> (u64, u64) {
    let outputs = h.executor.execute_block(vec![txn.clone()]).unwrap();
    assert_success!(outputs[0].status().to_owned());
    let fee = outputs[0].try_extract_fee_statement().unwrap().unwrap();
    let block = fee.execution_gas_used() + fee.io_gas_used();
    let (output, log) = h
        .executor
        .execute_transaction_with_gas_profiler(txn.clone())
        .unwrap();
    assert_success!(output.status().to_owned());
    let fee = output.try_extract_fee_statement().unwrap().unwrap();
    let plain = fee.execution_gas_used() + fee.io_gas_used();
    assert_eq!(u64::from(log.exec_io.total), plain);
    (block, plain)
}

/// Gas, flag off and flag on, of a call, in block and plain execution (execution plus IO).
#[derive(Debug, Clone, Copy)]
struct Total {
    block_off: u64,
    plain_off: u64,
    block_on: u64,
    plain_on: u64,
}

fn total(h: &mut MoveHarness, acc: &Account, name: &str, args: Vec<Vec<u8>>) -> Total {
    let txn = signed_entry(h, acc, name, args);
    set_metering(h, false);
    let (block_off, plain_off) = exec_io_gas(h, &txn);
    set_metering(h, true);
    let (block_on, plain_on) = exec_io_gas(h, &txn);
    set_metering(h, false);
    let t = Total {
        block_off,
        plain_off,
        block_on,
        plain_on,
    };
    println!("{name}: {t:?}");
    t
}

/// An `Object<Ds>` transaction argument is built by `object::address_to_object<Ds>`, which
/// loads `Ds` into the session before the entry function runs. The entry function moves `Ds`
/// out, unpacks it, drops the derived string and makes a common allocation. The quota that the
/// call needs must not be larger in block execution (where the string is an ID) than in plain
/// execution (where it is a struct).
///
/// Before the argument constructors ran with the transaction's meter under the flag, nothing
/// debited the load (the no-op meter took it), while unpacking and dropping `Ds` credited the
/// quota: 40 in block execution and 180 in plain execution, so plain execution got 140 more
/// free quota than block execution.
#[test]
fn test_object_argument_does_not_leave_block_with_less_quota() {
    let (mut h, _) = new_harness();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xbeef").unwrap());
    run_setup(&mut h, &acc, "init_obj", vec![
        arg(0u8),
        arg(3u64),
        arg(0u64),
    ]);
    let object = object_of(&h, &acc);
    h.new_epoch();
    exact_gas(&mut h);
    set_metering(&mut h, true);
    let txn = signed_entry(&mut h, &acc, "consume_obj_arg", vec![arg(object)]);
    let block = min_quota(&mut h, &txn, false);
    let plain = min_quota(&mut h, &txn, true);
    println!("consume_obj_arg: block {block} plain {plain}");
    assert!(block <= plain, "block needs {block}, plain needs {plain}");
}

/// What argument construction costs under flag 226, per constructor kind, and that block and
/// plain execution charge the same for it.
#[test]
fn test_argument_construction_is_metered_under_the_flag() {
    let prices = Prices::new();
    let (mut h, _) = new_harness();
    // Two objects holding a short and a wide derived string.
    let (short, wide) = (3u64, 100u64);
    let acc1 = h.new_account_at(AccountAddress::from_hex_literal("0xbee1").unwrap());
    let acc2 = h.new_account_at(AccountAddress::from_hex_literal("0xbee2").unwrap());
    run_setup(&mut h, &acc1, "init_obj", vec![
        arg(0u8),
        arg(short),
        arg(0u64),
    ]);
    run_setup(&mut h, &acc2, "init_obj", vec![
        arg(0u8),
        arg(wide),
        arg(0u64),
    ]);
    let (o1, o2) = (object_of(&h, &acc1), object_of(&h, &acc2));
    exact_gas(&mut h);

    let t = |h: &mut MoveHarness, name: &str, args: Vec<Vec<u8>>| total(h, &acc1, name, args);
    let base = t(&mut h, "noop", vec![]);
    let string = t(&mut h, "arg_str", vec![arg("hello".to_string())]);
    let option = t(&mut h, "arg_opt", vec![arg(vec![7u64])]);
    let fp32 = t(&mut h, "arg_fp32", vec![arg(5u64)]);
    let fp64 = t(&mut h, "arg_fp64", vec![arg(5u128)]);
    let both = t(&mut h, "arg_str_opt", vec![
        arg("hello".to_string()),
        arg(vec![7u64]),
    ]);
    let cold1 = t(&mut h, "arg_obj", vec![arg(o1)]);
    let cold2 = t(&mut h, "arg_obj", vec![arg(o2)]);
    let twice1 = t(&mut h, "arg_obj_twice", vec![arg(o1), arg(o1)]);
    let twice2 = t(&mut h, "arg_obj_twice", vec![arg(o2), arg(o2)]);
    let vec_obj = t(&mut h, "arg_vec_obj", vec![arg(vec![o1, o2])]);
    let ctl1 = t(&mut h, "arg_ctl", vec![arg(o1)]);
    let ctl2 = t(&mut h, "arg_ctl", vec![arg(o2)]);

    for (name, m) in [
        ("noop", base),
        ("string", string),
        ("option", option),
        ("fp32", fp32),
        ("fp64", fp64),
        ("string+option", both),
        ("object cold 1", cold1),
        ("object cold 2", cold2),
        ("object twice 1", twice1),
        ("object twice 2", twice2),
        ("vector<object>", vec_obj),
        ("control 1", ctl1),
        ("control 2", ctl2),
    ] {
        // The same gas in both executors, with the flag off and with it on.
        assert_eq!(m.block_off, m.plain_off, "{name} off");
        assert_eq!(m.block_on, m.plain_on, "{name} on: {m:?}");
        println!(
            "{name}: flag on adds {} (flag off {}, on {})",
            m.plain_on - m.plain_off,
            m.plain_off,
            m.plain_on
        );
    }

    assert_eq!(base.plain_on, base.plain_off);
    // A `String` argument runs no Move code: nothing is charged for it, flag on or off.
    assert_eq!(string.plain_on, string.plain_off);
    assert_eq!(
        both.plain_on - both.plain_off,
        option.plain_on - option.plain_off
    );
    // `Option` and the fixed-point types run Move code: the flag makes them cost something.
    for m in [option, fp32, fp64] {
        assert!(m.plain_on > m.plain_off);
    }
    // A cold `Object<Ds>` is charged, flag on: instructions, the loads' IO and the traversal of
    // `Ds`. Flag off the whole construction is free.
    assert_eq!(cold1.plain_off, cold2.plain_off);
    assert!(cold1.plain_on > cold1.plain_off);
    // The traversal of `Ds` is taken exactly once. A body that builds the same object itself
    // pays the same IO, flag on or off, and the traversal under the flag. So the difference
    // that the object's size makes under the flag is the same as for the control, plus nothing.
    let delta_traversal = 42
        * (prices.derived(calculate_width_for_constant_string(wide as usize))
            - prices.derived(calculate_width_for_constant_string(short as usize)));
    assert_eq!(
        cold2.plain_on - cold1.plain_on,
        (ctl2.plain_off - ctl1.plain_off) + delta_traversal,
        "the traversal of Ds is charged exactly once"
    );
    assert_eq!(
        ctl2.plain_on - ctl1.plain_on,
        (ctl2.plain_off - ctl1.plain_off) + delta_traversal
    );
    // When the resource is already in the session the next constructor adds no load: what a
    // second argument for the same object costs does not depend on the object's size.
    assert_eq!(
        twice1.plain_on - cold1.plain_on,
        twice2.plain_on - cold2.plain_on,
        "a cached Object<Ds> argument costs the same whatever Ds holds"
    );
    assert!(twice1.plain_on - cold1.plain_on < cold1.plain_on - cold1.plain_off);
}

fn block_status(h: &MoveHarness, txn: &SignedTransaction) -> TransactionStatus {
    h.executor.execute_block(vec![txn.clone()]).unwrap()[0]
        .status()
        .clone()
}

/// Running out of gas while an argument is constructed is an `OUT_OF_GAS` under the flag, the
/// status the body would give, not a deserialization error or an abort. A constructor that
/// aborts (the object does not exist) keeps its status, with the flag on or off.
#[test]
fn test_argument_construction_out_of_gas_and_abort_statuses() {
    let (mut h, _) = new_harness();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xbeef").unwrap());
    run_setup(&mut h, &acc, "init_obj", vec![
        arg(0u8),
        arg(3u64),
        arg(0u64),
    ]);
    let object = object_of(&h, &acc);
    exact_gas(&mut h);

    // Gas that suffices flag off, where the constructor is free, and not flag on.
    let txn = signed_entry(&mut h, &acc, "arg_obj", vec![arg(object)]);
    set_metering(&mut h, false);
    let (off, _) = exec_io_gas(&h, &txn);
    set_metering(&mut h, true);
    let (on, _) = exec_io_gas(&h, &txn);
    assert!(on > off);
    let max_gas = off + (on - off) / 2;
    let limited =
        signed_entry_with_gas(&mut h, &acc, "dtest", "arg_obj", vec![arg(object)], max_gas);
    set_metering(&mut h, false);
    assert_success!(block_status(&h, &limited));
    set_metering(&mut h, true);
    let status = block_status(&h, &limited);
    println!("max gas {max_gas} (flag off needs {off}, on {on}): {status:?}");
    assert_eq!(
        status,
        TransactionStatus::Keep(ExecutionStatus::OutOfGas),
        "block execution"
    );
    // The plain gas profiler, which also has to finish consistently with the constructor's
    // frames cut short.
    let plain = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        h.executor
            .execute_transaction_with_gas_profiler(limited.clone())
            .unwrap()
            .0
            .status()
            .clone()
    }));
    println!("plain profiler: {plain:?}");
    assert_eq!(
        plain.expect("the gas profiler must not panic"),
        TransactionStatus::Keep(ExecutionStatus::OutOfGas)
    );

    // A missing object is the constructor's own abort, the same with the flag on and off.
    let missing = signed_entry(&mut h, &acc, "arg_obj", vec![arg(
        AccountAddress::from_hex_literal("0x1234").unwrap(),
    )]);
    set_metering(&mut h, false);
    let off = block_status(&h, &missing);
    set_metering(&mut h, true);
    let on = block_status(&h, &missing);
    println!("missing object: off {off:?}, on {on:?}");
    assert_eq!(off, on);
    assert!(matches!(
        on,
        TransactionStatus::Keep(ExecutionStatus::MoveAbort { .. })
    ));
}

/// A view function's `Object<Ds>` argument is built with the view's gas meter under the flag:
/// the gas that the view reports includes it.
#[test]
fn test_view_function_argument_construction_is_metered_under_the_flag() {
    let (mut h, _) = new_harness();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xbeef").unwrap());
    run_setup(&mut h, &acc, "init_obj", vec![
        arg(0u8),
        arg(3u64),
        arg(0u64),
    ]);
    let object = object_of(&h, &acc);
    exact_gas(&mut h);
    let run = |h: &mut MoveHarness, on: bool| {
        set_metering(h, on);
        let out = h.execute_view_function(entry("view_obj"), vec![], vec![arg(object)]);
        assert!(out.values.is_ok(), "{:?}", out.values.err());
        out.gas_used
    };
    let off = run(&mut h, false);
    let on = run(&mut h, true);
    println!("view_obj: gas off {off}, on {on}");
    assert!(on > off);
}
