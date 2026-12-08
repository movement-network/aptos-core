// Copyright © Aptos Foundation
// SPDX-License-Identifier: Apache-2.0

use crate::{assert_success, tests::common, MoveHarness};
use aptos_framework::BuildOptions;
use aptos_gas_schedule::{AbstractValueSizeGasParameters, InitialGasSchedule};
use aptos_language_e2e_tests::account::Account;
use aptos_package_builder::PackageBuilder;
use aptos_types::{
    move_utils::MemberId,
    on_chain_config::FeatureFlag,
    transaction::{ExecutionStatus, TransactionStatus},
};
use move_core_types::{account_address::AccountAddress, vm_status::StatusCode};
use std::str::FromStr;

/// Switches value-graph traversal metering on or off through the on-chain feature flag.
fn set_value_graph_metering(h: &mut MoveHarness, enabled: bool) {
    let flag = vec![FeatureFlag::METER_VALUE_GRAPH_TRAVERSALS];
    if enabled {
        h.enable_features(flag, vec![]);
    } else {
        h.enable_features(vec![], flag);
    }
}

/// Generates a module with a `depth`-deep single-field wrapper chain
/// (`D1{f: D2} ... D{depth}{f: u8}`) and entries `run` and `run_size` that build a
/// `vector<D1>` of `n_elems` such values and pass it `iters` times to `bcs::to_bytes`
/// and `bcs::serialized_size` respectively.
fn deep_wrapper_source(depth: usize, n_elems: u64, iters: u64) -> String {
    let mut src =
        String::from("module 0xcafe::test {\n    use std::bcs;\n    use std::vector;\n\n");
    for k in 1..depth {
        src.push_str(&format!("    struct D{} has drop {{ f: D{} }}\n", k, k + 1));
    }
    src.push_str(&format!("    struct D{} has drop {{ f: u8 }}\n\n", depth));

    let mut ctor = String::from("0u8");
    for k in (1..=depth).rev() {
        ctor = format!("D{}{{f:{}}}", k, ctor);
    }

    for (name, native) in [("run", "to_bytes"), ("run_size", "serialized_size")] {
        src.push_str(&format!("    public entry fun {name}() {{\n"));
        src.push_str("        let v = vector::empty<D1>();\n");
        src.push_str("        let i: u64 = 0;\n");
        src.push_str(&format!(
            "        while (i < {n_elems}) {{ vector::push_back(&mut v, {ctor}); i = i + 1; }};\n"
        ));
        src.push_str("        let j: u64 = 0;\n");
        src.push_str(&format!(
            "        while (j < {iters}) {{ let _b = bcs::{native}(&v); j = j + 1; }}\n"
        ));
        src.push_str("    }\n");
    }
    src.push('}');
    src
}

fn publish_deep_wrapper(
    h: &mut MoveHarness,
    acc: &Account,
    depth: usize,
    n_elems: u64,
    iters: u64,
) {
    let mut builder = PackageBuilder::new("P");
    builder.add_source("test", &deep_wrapper_source(depth, n_elems, iters));
    builder.add_local_dep(
        "MoveStdlib",
        &common::framework_dir_path("move-stdlib").to_string_lossy(),
    );
    let path = builder.write_to_temp().unwrap();
    assert_success!(h.publish_package_with_options(
        acc,
        path.path(),
        BuildOptions::move_2().set_latest_language(),
    ));
}

fn run_id() -> MemberId {
    MemberId::from_str("0xcafe::test::run").unwrap()
}

#[test]
fn test_bcs_to_bytes_value_size_metering() {
    let mut h = MoveHarness::new();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xcafe").unwrap());
    publish_deep_wrapper(&mut h, &acc, 120, 100, 30);

    let gas_off = h.evaluate_entry_function_gas(&acc, run_id(), vec![], vec![]);
    set_value_graph_metering(&mut h, true);
    let gas_on = h.evaluate_entry_function_gas(&acc, run_id(), vec![], vec![]);

    println!("bcs::to_bytes gas  off={gas_off}  on={gas_on}");
    assert!(
        gas_on > gas_off * 20,
        "value-size metering should dominate: on={gas_on} off={gas_off}"
    );
}

#[test]
fn test_bcs_to_bytes_execution_limit() {
    let mut h = MoveHarness::new();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xcafe").unwrap());
    publish_deep_wrapper(&mut h, &acc, 120, 200, 100);

    assert_success!(h.run_entry_function(&acc, run_id(), vec![], vec![]));

    // Enable the feature flag.
    set_value_graph_metering(&mut h, true);

    let status = h.run_entry_function(&acc, run_id(), vec![], vec![]);
    assert!(matches!(
        status,
        TransactionStatus::Keep(ExecutionStatus::MiscellaneousError(Some(
            StatusCode::EXECUTION_LIMIT_REACHED
        )))
    ));
}

/// With the flag off (the default) `bcs::to_bytes` and `bcs::serialized_size` cost
/// exactly what they cost before the flag existed, and switching the flag off again
/// restores that cost.
#[test]
fn test_bcs_value_size_metering_off_keeps_gas() {
    let mut h = MoveHarness::new();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xcafe").unwrap());
    publish_deep_wrapper(&mut h, &acc, 120, 100, 30);

    for name in ["run", "run_size"] {
        let fun = MemberId::from_str(&format!("0xcafe::test::{name}")).unwrap();
        let gas_off = h.evaluate_entry_function_gas(&acc, fun.clone(), vec![], vec![]);
        set_value_graph_metering(&mut h, true);
        let gas_on = h.evaluate_entry_function_gas(&acc, fun.clone(), vec![], vec![]);
        set_value_graph_metering(&mut h, false);
        let gas_off_again = h.evaluate_entry_function_gas(&acc, fun, vec![], vec![]);

        println!("{name} gas  off={gas_off}  on={gas_on}  off_again={gas_off_again}");
        assert!(gas_on > gas_off, "{name}: on={gas_on} off={gas_off}");
        assert_eq!(gas_off_again, gas_off, "{name}: flag off must not charge");
    }
}

// A `vector<D1>` of `n` depth-120 single-field values holds `1 + 121 * n` value
// nodes, so a few hundred input bytes expand into thousands of value nodes.
const SMALL_ELEMS: u64 = 60;
const LARGE_ELEMS: u64 = 100;

/// Generates a module for exercising deserialize-side value-node metering. `D1{f: D2}
/// ... D{depth}{f: u8}` is a single-field wrapper chain (all `copy`+`store`+`drop`),
/// so a `vector<D1>` of `n` elements is only ~`n` input bytes but ~`(depth + 1) * n`
/// value nodes. The entries let a test store a value with the flag off, then load it
/// with `borrow_global`, unpack it with `from_bytes` (via `copyable_any`), read it
/// back through the table natives (`init_table`/`load_table`), or check it with
/// `object::exists_at` (`init_object`/`check_object`) once the flag is on —
/// deserialization is never capped, so it is charged, not rejected.
fn deep_deser_source(depth: usize) -> String {
    let mut src = String::from(
        "module 0xcafe::test {\n    use std::signer;\n    use std::vector;\n    use aptos_std::copyable_any;\n    use aptos_std::table::{Self, Table};\n    use aptos_framework::object;\n\n",
    );
    for k in 1..depth {
        src.push_str(&format!(
            "    struct D{} has drop, store, copy {{ f: D{} }}\n",
            k,
            k + 1
        ));
    }
    src.push_str(&format!(
        "    struct D{} has drop, store, copy {{ f: u8 }}\n\n",
        depth
    ));
    src.push_str("    struct Big has key { v: vector<D1> }\n");
    src.push_str("    struct Holder has key { a: copyable_any::Any }\n");
    src.push_str("    struct BigTable has key { t: Table<u64, vector<D1>> }\n");
    src.push_str("    struct ObjAddr has key { a: address }\n");
    src.push_str("    struct EmptyObjAddr has key { a: address }\n\n");

    // Nested single-field constructor: D1{f:D2{f: ... D{depth}{f:0u8} ...}}.
    let mut ctor = String::from("0u8");
    for k in (1..=depth).rev() {
        ctor = format!("D{}{{f:{}}}", k, ctor);
    }

    src.push_str("    fun build(n: u64): vector<D1> {\n");
    src.push_str("        let v = vector::empty<D1>();\n");
    src.push_str("        let i: u64 = 0;\n");
    src.push_str(&format!(
        "        while (i < n) {{ vector::push_back(&mut v, {ctor}); i = i + 1; }};\n"
    ));
    src.push_str("        v\n    }\n\n");

    src.push_str("    public entry fun init_big(s: &signer, n: u64) {\n");
    src.push_str("        move_to(s, Big { v: build(n) });\n    }\n\n");

    src.push_str("    public entry fun load_big(addr: address) acquires Big {\n");
    src.push_str("        let b = borrow_global<Big>(addr);\n");
    src.push_str("        let _len = vector::length(&b.v);\n    }\n\n");

    src.push_str("    public entry fun init_holder(s: &signer, n: u64) {\n");
    src.push_str("        move_to(s, Holder { a: copyable_any::pack(build(n)) });\n    }\n\n");

    src.push_str("    public entry fun unpack_holder(addr: address) acquires Holder {\n");
    src.push_str("        let Holder { a } = move_from<Holder>(addr);\n");
    src.push_str("        let _v = copyable_any::unpack<vector<D1>>(a);\n    }\n\n");

    src.push_str("    public entry fun init_table(s: &signer, n: u64, m: u64) {\n");
    src.push_str("        let t = table::new<u64, vector<D1>>();\n");
    src.push_str("        let k: u64 = 0;\n");
    src.push_str("        while (k < m) { table::add(&mut t, k, build(n)); k = k + 1; };\n");
    src.push_str("        move_to(s, BigTable { t });\n    }\n\n");

    src.push_str("    public entry fun load_table(addr: address, m: u64) acquires BigTable {\n");
    src.push_str("        let b = borrow_global<BigTable>(addr);\n");
    src.push_str("        let k: u64 = 0;\n");
    src.push_str("        while (k < m) { let _len = vector::length(table::borrow(&b.t, k)); k = k + 1; };\n");
    src.push_str("    }\n\n");

    src.push_str("    public entry fun init_object(s: &signer, n: u64) {\n");
    src.push_str("        let cref = object::create_object(signer::address_of(s));\n");
    src.push_str("        move_to(&object::generate_signer(&cref), Big { v: build(n) });\n");
    src.push_str("        move_to(s, ObjAddr { a: object::address_from_constructor_ref(&cref) });\n    }\n\n");

    src.push_str("    public entry fun check_object(addr: address) acquires ObjAddr {\n");
    src.push_str("        let a = borrow_global<ObjAddr>(addr).a;\n");
    src.push_str("        assert!(object::object_exists<Big>(a), 1);\n    }\n\n");

    // Entries for checking that each value is charged once per transaction, that a
    // missing resource is not charged, and that each table native that loads an entry
    // pays while `add` on a fresh key does not.
    src.push_str(
        r#"    public entry fun load_big_twice(addr: address) acquires Big {
        let _a = vector::length(&borrow_global<Big>(addr).v);
        let _b = vector::length(&borrow_global<Big>(addr).v);
    }

    public entry fun check_object_twice(addr: address) acquires ObjAddr {
        let a = borrow_global<ObjAddr>(addr).a;
        assert!(object::object_exists<Big>(a), 1);
        assert!(object::object_exists<Big>(a), 1);
    }

    public entry fun check_then_load(addr: address) acquires ObjAddr, Big {
        let a = borrow_global<ObjAddr>(addr).a;
        assert!(object::object_exists<Big>(a), 1);
        let _len = vector::length(&borrow_global<Big>(a).v);
    }

    public entry fun init_empty_object(s: &signer) {
        let cref = object::create_object(signer::address_of(s));
        move_to(s, EmptyObjAddr { a: object::address_from_constructor_ref(&cref) });
    }

    public entry fun check_missing(addr: address) acquires EmptyObjAddr {
        let a = borrow_global<EmptyObjAddr>(addr).a;
        assert!(!object::object_exists<Big>(a), 2);
    }

    public entry fun check_core(addr: address) acquires EmptyObjAddr {
        let a = borrow_global<EmptyObjAddr>(addr).a;
        assert!(object::is_object(a), 3);
    }

    public entry fun load_table_twice(addr: address, m: u64) acquires BigTable {
        let b = borrow_global<BigTable>(addr);
        let k: u64 = 0;
        while (k < m) {
            let _x = vector::length(table::borrow(&b.t, k));
            let _y = vector::length(table::borrow(&b.t, k));
            k = k + 1;
        };
    }

    public entry fun contains_table(addr: address, m: u64) acquires BigTable {
        let b = borrow_global<BigTable>(addr);
        let k: u64 = 0;
        while (k < m) { assert!(table::contains(&b.t, k), 4); k = k + 1; };
    }

    public entry fun touch_table(s: &signer) acquires BigTable {
        let _b = borrow_global_mut<BigTable>(signer::address_of(s));
    }

    public entry fun add_table(s: &signer, n: u64, from: u64, to: u64) acquires BigTable {
        let b = borrow_global_mut<BigTable>(signer::address_of(s));
        let k: u64 = from;
        while (k < to) { table::add(&mut b.t, k, build(n)); k = k + 1; };
    }

    public entry fun remove_table(s: &signer, from: u64, to: u64) acquires BigTable {
        let b = borrow_global_mut<BigTable>(signer::address_of(s));
        let k: u64 = from;
        while (k < to) { let _v = table::remove(&mut b.t, k); k = k + 1; };
    }

"#,
    );

    src.push_str("    public entry fun roundtrip(n: u64, iters: u64) {\n");
    src.push_str("        let a = copyable_any::pack(build(n));\n");
    src.push_str("        let i: u64 = 0;\n");
    src.push_str("        while (i < iters) {\n");
    src.push_str("            let _v = copyable_any::unpack<vector<D1>>(copy a);\n");
    src.push_str("            i = i + 1;\n        };\n    }\n}");
    src
}

fn publish_deep_deser(h: &mut MoveHarness, acc: &Account) {
    let mut builder = PackageBuilder::new("P");
    builder.add_source("test", &deep_deser_source(120));
    builder.add_local_dep(
        "AptosFramework",
        &common::framework_dir_path("aptos-framework").to_string_lossy(),
    );
    builder.add_local_dep(
        "AptosStdlib",
        &common::framework_dir_path("aptos-stdlib").to_string_lossy(),
    );
    builder.add_local_dep(
        "MoveStdlib",
        &common::framework_dir_path("move-stdlib").to_string_lossy(),
    );
    let path = builder.write_to_temp().unwrap();
    assert_success!(h.publish_package_with_options(
        acc,
        path.path(),
        BuildOptions::move_2().set_latest_language(),
    ));
}

fn entry(name: &str) -> MemberId {
    MemberId::from_str(&format!("0xcafe::test::{name}")).unwrap()
}

/// Deserializing a value via `from_bytes` (reached through `copyable_any::unpack`)
/// must cost execution gas proportional to the produced node count once the flag is
/// on. Loops `unpack` so the traversal charge dominates the transaction.
#[test]
fn test_from_bytes_value_node_metering() {
    let mut h = MoveHarness::new();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xcafe").unwrap());
    publish_deep_deser(&mut h, &acc);

    let args = vec![
        bcs::to_bytes(&SMALL_ELEMS).unwrap(),
        bcs::to_bytes(&30u64).unwrap(),
    ];
    let gas_off = h.evaluate_entry_function_gas(&acc, entry("roundtrip"), vec![], args.clone());
    // Enabling the flag activates the per-node deserialize charge. The baseline is
    // measured at genesis (flag off); enabling the on-chain flag switches it on.
    set_value_graph_metering(&mut h, true);
    let gas_on = h.evaluate_entry_function_gas(&acc, entry("roundtrip"), vec![], args);

    println!("from_bytes gas  off={gas_off}  on={gas_on}");
    assert!(
        gas_on > gas_off * 20,
        "deserialize node metering should dominate: on={gas_on} off={gas_off}"
    );
}

/// Deserialization has no node-count limit: a large value unpacks via
/// `copyable_any::unpack` (`from_bytes`) once the flag is on and is only charged for
/// the traversal, never rejected. Gas, not a hard cap, bounds deserialization.
#[test]
fn test_from_bytes_large_value_unpacks() {
    let mut h = MoveHarness::new();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xcafe").unwrap());
    publish_deep_deser(&mut h, &acc);

    let n = vec![bcs::to_bytes(&LARGE_ELEMS).unwrap()];
    assert_success!(h.run_entry_function(&acc, entry("init_holder"), vec![], n));

    set_value_graph_metering(&mut h, true);
    let addr = vec![bcs::to_bytes(acc.address()).unwrap()];
    assert_success!(h.run_entry_function(&acc, entry("unpack_holder"), vec![], addr));
}

/// Loading a present resource with `borrow_global` must cost execution gas
/// proportional to its node count once the flag is on. The load path makes no
/// `bcs` calls, so the off-vs-on delta isolates this charge.
#[test]
fn test_load_resource_value_node_metering() {
    let mut h = MoveHarness::new();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xcafe").unwrap());
    publish_deep_deser(&mut h, &acc);

    let n = vec![bcs::to_bytes(&SMALL_ELEMS).unwrap()];
    assert_success!(h.run_entry_function(&acc, entry("init_big"), vec![], n));

    let addr = vec![bcs::to_bytes(acc.address()).unwrap()];
    let gas_off = h.evaluate_entry_function_gas(&acc, entry("load_big"), vec![], addr.clone());
    set_value_graph_metering(&mut h, true);
    let gas_on = h.evaluate_entry_function_gas(&acc, entry("load_big"), vec![], addr);

    println!("load_resource gas  off={gas_off}  on={gas_on}");
    assert!(
        gas_on > gas_off * 3,
        "resource-load node metering should raise gas: on={gas_on} off={gas_off}"
    );
}

/// The same for the bytecode load path: a large stored resource loads with
/// `borrow_global` once the flag is on, bounded by the per-node gas charge rather than
/// any node-count cap.
#[test]
fn test_load_resource_large_value_loads() {
    let mut h = MoveHarness::new();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xcafe").unwrap());
    publish_deep_deser(&mut h, &acc);

    let n = vec![bcs::to_bytes(&LARGE_ELEMS).unwrap()];
    assert_success!(h.run_entry_function(&acc, entry("init_big"), vec![], n));

    set_value_graph_metering(&mut h, true);
    let addr = vec![bcs::to_bytes(acc.address()).unwrap()];
    assert_success!(h.run_entry_function(&acc, entry("load_big"), vec![], addr));
}

/// The table natives deserialize a value from storage on `table::borrow`, so loading it
/// must cost execution gas proportional to its node count once the flag is on. Each
/// distinct key is deserialized once per transaction, so borrowing `M` keys forces `M`
/// independent deserializations; the off-vs-on delta isolates the per-node charge
/// added to the table natives.
#[test]
fn test_table_load_value_node_metering() {
    const M: u64 = 10;
    let mut h = MoveHarness::new();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xcafe").unwrap());
    publish_deep_deser(&mut h, &acc);

    let init_args = vec![
        bcs::to_bytes(&SMALL_ELEMS).unwrap(),
        bcs::to_bytes(&M).unwrap(),
    ];
    assert_success!(h.run_entry_function(&acc, entry("init_table"), vec![], init_args));

    let load_args = vec![
        bcs::to_bytes(acc.address()).unwrap(),
        bcs::to_bytes(&M).unwrap(),
    ];
    let gas_off =
        h.evaluate_entry_function_gas(&acc, entry("load_table"), vec![], load_args.clone());
    set_value_graph_metering(&mut h, true);
    let gas_on = h.evaluate_entry_function_gas(&acc, entry("load_table"), vec![], load_args);

    println!("table load gas  off={gas_off}  on={gas_on}");
    assert!(
        gas_on > gas_off * 3,
        "table deserialize node metering should raise gas: on={gas_on} off={gas_off}"
    );
}

/// Table loads have no node-count limit either: a large value deserializes through
/// `table::borrow` once the flag is on and is only charged for the traversal, never
/// rejected.
#[test]
fn test_table_load_large_value_loads() {
    let mut h = MoveHarness::new();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xcafe").unwrap());
    publish_deep_deser(&mut h, &acc);

    let init_args = vec![
        bcs::to_bytes(&LARGE_ELEMS).unwrap(),
        bcs::to_bytes(&1u64).unwrap(),
    ];
    assert_success!(h.run_entry_function(&acc, entry("init_table"), vec![], init_args));

    set_value_graph_metering(&mut h, true);
    let load_args = vec![
        bcs::to_bytes(acc.address()).unwrap(),
        bcs::to_bytes(&1u64).unwrap(),
    ];
    assert_success!(h.run_entry_function(&acc, entry("load_table"), vec![], load_args));
}

/// `object::exists_at` loads and deserializes the resource it checks for, so the check
/// must cost execution gas proportional to the node count once the flag is on. The
/// transaction itself only loads `ObjAddr` and `ObjectCore`, so the off-vs-on delta is
/// the charge in the `exists_at` native.
#[test]
fn test_object_exists_at_value_node_metering() {
    let mut h = MoveHarness::new();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xcafe").unwrap());
    publish_deep_deser(&mut h, &acc);

    let n = vec![bcs::to_bytes(&SMALL_ELEMS).unwrap()];
    assert_success!(h.run_entry_function(&acc, entry("init_object"), vec![], n));

    let addr = vec![bcs::to_bytes(acc.address()).unwrap()];
    let gas_off = h.evaluate_entry_function_gas(&acc, entry("check_object"), vec![], addr.clone());
    set_value_graph_metering(&mut h, true);
    let gas_on = h.evaluate_entry_function_gas(&acc, entry("check_object"), vec![], addr);

    println!("object exists_at gas  off={gas_off}  on={gas_on}");
    assert!(
        gas_on > gas_off * 3,
        "exists_at node metering should raise gas: on={gas_on} off={gas_off}"
    );
}

/// With the flag off (the default) the deserialize paths cost exactly what they cost
/// before the flag existed, and switching the flag off again restores that cost.
#[test]
fn test_deserialize_value_node_metering_off_keeps_gas() {
    let mut h = MoveHarness::new();
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xcafe").unwrap());
    publish_deep_deser(&mut h, &acc);

    let n = bcs::to_bytes(&SMALL_ELEMS).unwrap();
    let m = bcs::to_bytes(&10u64).unwrap();
    let addr = bcs::to_bytes(acc.address()).unwrap();
    for (name, args) in [
        ("init_big", vec![n.clone()]),
        ("init_table", vec![n.clone(), m.clone()]),
        ("init_object", vec![n.clone()]),
    ] {
        assert_success!(h.run_entry_function(&acc, entry(name), vec![], args));
    }

    let workloads = [
        ("load_big", vec![addr.clone()]),
        ("roundtrip", vec![n, bcs::to_bytes(&30u64).unwrap()]),
        ("load_table", vec![addr.clone(), m]),
        ("check_object", vec![addr]),
    ];
    for (name, args) in workloads {
        let gas_off = h.evaluate_entry_function_gas(&acc, entry(name), vec![], args.clone());
        set_value_graph_metering(&mut h, true);
        let gas_on = h.evaluate_entry_function_gas(&acc, entry(name), vec![], args.clone());
        set_value_graph_metering(&mut h, false);
        let gas_off_again = h.evaluate_entry_function_gas(&acc, entry(name), vec![], args);

        println!("{name} gas  off={gas_off}  on={gas_on}  off_again={gas_off_again}");
        assert!(gas_on > gas_off, "{name}: on={gas_on} off={gas_off}");
        assert_eq!(gas_off_again, gas_off, "{name}: flag off must not charge");
    }
}

/// What a table native adds under flag 226 for the traversal of a `u64` key: the base plus
/// 42 per abstract value unit.
fn u64_key_charge() -> u64 {
    1101 + 42 * u64::from(AbstractValueSizeGasParameters::initial().u64)
}

fn u64_arg(v: u64) -> Vec<u8> {
    bcs::to_bytes(&v).unwrap()
}

/// Exact internal gas (execution plus IO) of one successful entry call, read from the
/// gas profiler. Gas units round too coarsely to tell one charge from two.
fn internal_gas(h: &mut MoveHarness, acc: &Account, name: &str, args: Vec<Vec<u8>>) -> u64 {
    let txn = h.create_entry_function(acc, entry(name), vec![], args);
    let (output, log) = h
        .executor
        .execute_transaction_with_gas_profiler(txn)
        .unwrap();
    assert_success!(output.status().to_owned());
    h.executor.apply_write_set(output.write_set());
    u64::from(log.exec_io.total)
}

/// Internal gas the flag adds to one call of `name`: flag on minus flag off. A call that
/// changes state passes different `args_on` (fresh keys) so both runs see the same state.
fn metering_delta(
    h: &mut MoveHarness,
    acc: &Account,
    name: &str,
    args_off: Vec<Vec<u8>>,
    args_on: Vec<Vec<u8>>,
) -> u64 {
    let off = internal_gas(h, acc, name, args_off);
    set_value_graph_metering(h, true);
    let on = internal_gas(h, acc, name, args_on);
    set_value_graph_metering(h, false);
    assert!(on >= off, "{name}: on={on} off={off}");
    on - off
}

/// Publishes the deserialize module and stores a `Big`, an object holding a `Big`, an
/// object without one, and a table with `m` entries, all with the flag off.
fn setup_charged_once(h: &mut MoveHarness, m: u64) -> Account {
    let acc = h.new_account_at(AccountAddress::from_hex_literal("0xcafe").unwrap());
    publish_deep_deser(h, &acc);
    let n = u64_arg(SMALL_ELEMS);
    for (name, args) in [
        ("init_big", vec![n.clone()]),
        ("init_object", vec![n.clone()]),
        ("init_empty_object", vec![]),
        ("init_table", vec![n, u64_arg(m)]),
    ] {
        assert_success!(h.run_entry_function(&acc, entry(name), vec![], args));
    }
    acc
}

/// Asserts that a workload reading a value twice in one transaction adds exactly the
/// flag-on charge of the workload reading it once: the second access is a data-cache
/// hit and must not pay again.
fn assert_charged_once(
    h: &mut MoveHarness,
    acc: &Account,
    once: &str,
    twice: &str,
    args: Vec<Vec<u8>>,
) {
    let delta_once = metering_delta(h, acc, once, args.clone(), args.clone());
    let delta_twice = metering_delta(h, acc, twice, args.clone(), args);
    println!("{once} delta={delta_once}  {twice} delta={delta_twice}");
    assert!(
        delta_once > 0,
        "{once}: the flag must charge the first load"
    );
    assert_eq!(
        delta_twice, delta_once,
        "{twice}: a cached value must not be charged again"
    );
}

/// `borrow_global` twice on the same resource: the interpreter charges only the load
/// that misses the data cache.
#[test]
fn test_load_resource_value_node_metering_charges_once() {
    let mut h = MoveHarness::new();
    let acc = setup_charged_once(&mut h, 1);
    let addr = bcs::to_bytes(acc.address()).unwrap();
    assert_charged_once(&mut h, &acc, "load_big", "load_big_twice", vec![addr]);
}

/// `object::exists_at` twice, and `object::exists_at` followed by `borrow_global`, on
/// the same resource: only the first load is charged.
#[test]
fn test_object_exists_at_value_node_metering_charges_once() {
    let mut h = MoveHarness::new();
    let acc = setup_charged_once(&mut h, 1);
    let addr = bcs::to_bytes(acc.address()).unwrap();
    assert_charged_once(&mut h, &acc, "check_object", "check_object_twice", vec![
        addr.clone(),
    ]);
    assert_charged_once(&mut h, &acc, "check_object", "check_then_load", vec![addr]);
}

/// `table::borrow` twice on each key: the second borrow of a key loads nothing.
#[test]
fn test_table_load_value_node_metering_charges_once() {
    const M: u64 = 5;
    let mut h = MoveHarness::new();
    let acc = setup_charged_once(&mut h, M);
    let args = vec![bcs::to_bytes(acc.address()).unwrap(), u64_arg(M)];
    let delta_once = metering_delta(&mut h, &acc, "load_table", args.clone(), args.clone());
    let delta_twice = metering_delta(&mut h, &acc, "load_table_twice", args.clone(), args);
    println!("load_table delta={delta_once}  load_table_twice delta={delta_twice}");
    assert!(delta_once > 0, "the flag must charge the first load");
    // The second borrow of a key loads nothing, so it pays no value traversal. It does
    // serialize the key again, and every attempted key serialization pays the key's own
    // traversal.
    assert_eq!(
        delta_twice,
        delta_once + M * u64_key_charge(),
        "a cached value must not be charged again, but its key is"
    );
}

/// `object::exists_at` on a resource that is not there has nothing to walk, so the flag
/// adds the same to `check_missing`, which calls it, as to `check_core`, which does the
/// same work without the call.
#[test]
fn test_object_exists_at_missing_resource_not_metered() {
    let mut h = MoveHarness::new();
    let acc = setup_charged_once(&mut h, 1);
    let addr = vec![bcs::to_bytes(acc.address()).unwrap()];
    let delta_missing = metering_delta(&mut h, &acc, "check_missing", addr.clone(), addr.clone());
    let delta_core = metering_delta(&mut h, &acc, "check_core", addr.clone(), addr);
    println!("check_missing delta={delta_missing}  check_core delta={delta_core}");
    assert_eq!(delta_missing, delta_core);
}

/// With the flag on, every table native that loads an existing entry pays for it, the
/// same amount each, and `add` on a fresh key, which loads nothing, pays only for its key.
/// `touch_table` borrows the `BigTable` resource like all of them and nothing else, so
/// its delta is the baseline.
#[test]
fn test_table_ops_value_node_metering() {
    const K: u64 = 5;
    let mut h = MoveHarness::new();
    let acc = setup_charged_once(&mut h, 2 * K);
    let addr = bcs::to_bytes(acc.address()).unwrap();
    let n = u64_arg(SMALL_ELEMS);

    let delta_touch = metering_delta(&mut h, &acc, "touch_table", vec![], vec![]);
    let read = vec![addr, u64_arg(K)];
    let delta_borrow = metering_delta(&mut h, &acc, "load_table", read.clone(), read.clone());
    let delta_contains = metering_delta(&mut h, &acc, "contains_table", read.clone(), read);
    // Removes keys [0, K) with the flag off and [K, 2K) with it on.
    let delta_remove = metering_delta(
        &mut h,
        &acc,
        "remove_table",
        vec![u64_arg(0), u64_arg(K)],
        vec![u64_arg(K), u64_arg(2 * K)],
    );
    // Adds fresh keys [2K, 3K) with the flag off and [3K, 4K) with it on.
    let delta_add = metering_delta(
        &mut h,
        &acc,
        "add_table",
        vec![n.clone(), u64_arg(2 * K), u64_arg(3 * K)],
        vec![n, u64_arg(3 * K), u64_arg(4 * K)],
    );

    println!(
        "table deltas  touch={delta_touch} borrow={delta_borrow} contains={delta_contains} \
         remove={delta_remove} add={delta_add}"
    );
    assert!(
        delta_borrow > delta_touch,
        "borrow must pay for the entries"
    );
    assert_eq!(
        delta_contains, delta_borrow,
        "contains must pay like borrow"
    );
    assert_eq!(delta_remove, delta_borrow, "remove must pay like borrow");
    // A fresh add loads nothing, so it pays only for its K keys.
    assert_eq!(
        delta_add,
        delta_touch + K * u64_key_charge(),
        "add on a fresh key must pay for its key and not for a value"
    );
}
