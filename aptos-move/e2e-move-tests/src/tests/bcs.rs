// Copyright © Aptos Foundation
// SPDX-License-Identifier: Apache-2.0

use crate::{assert_success, tests::common, MoveHarness};
use aptos_framework::BuildOptions;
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
