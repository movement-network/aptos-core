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
use move_core_types::account_address::AccountAddress;
use std::str::FromStr;

const TEST_SOURCE: &str = r#"
module 0xcafe::dtest {
    use std::bcs;
    use std::signer;
    use std::string;
    use std::vector;
    use aptos_std::table::{Self, Table};
    use aptos_framework::aggregator_v2::{Self, Aggregator, AggregatorSnapshot, DerivedStringSnapshot};
    use aptos_framework::object;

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
    let MemberId {
        module_id,
        member_id,
    } = MemberId::from_str(&format!("0xcafe::{module}::{name}")).unwrap();
    acc.transaction()
        .chain_id(h.executor.get_chain_id())
        .ttl(h.executor.get_block_time() + 3_600_000_000)
        .sequence_number(h.sequence_number(acc.address()))
        .max_gas_amount(h.max_gas_per_txn)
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

/// What a table operation adds for its `u64` key under flag 226. None until the key charge
/// exists.
const TABLE_KEY_CHARGE: u64 = 0;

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
