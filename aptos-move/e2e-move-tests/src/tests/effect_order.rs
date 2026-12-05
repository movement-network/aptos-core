// Copyright © Aptos Foundation
// SPDX-License-Identifier: Apache-2.0

//! The error reported when several resources of one account fail to serialize must not depend on
//! the order in which their modules were loaded on the executing node.

use crate::{assert_success, tests::common, MoveHarness};
use aptos_framework::BuildOptions;
use aptos_language_e2e_tests::executor::FakeExecutor;
use aptos_types::{
    move_utils::MemberId,
    transaction::{ExecutionStatus, TransactionStatus},
};
use move_core_types::{account_address::AccountAddress, vm_status::StatusCode};
use std::str::FromStr;

/// Runs, in one block, an entry function that loads `warm_up_module` first, then a transaction
/// writing both `0x1::effect_order_a::A` and `0x1::effect_order_b::B` to the same account. Each
/// block gets a fresh module cache, so the warm-up decides which struct name is interned first.
fn run_with_load_order(warm_up_module: &str) -> TransactionStatus {
    let mut h =
        MoveHarness::new_with_executor(FakeExecutor::from_head_genesis().set_not_parallel());
    let framework = h.aptos_framework_account();
    assert_success!(h.publish_package_with_options(
        &framework,
        &common::test_dir_path("effect_order.data/pack"),
        BuildOptions::move_2().set_latest_language(),
    ));

    let acc = h.new_account_at(AccountAddress::from_hex_literal("0x123").unwrap());
    let warm_up = h.create_entry_function(
        &acc,
        MemberId::from_str(&format!("0x1::{}::touch", warm_up_module)).unwrap(),
        vec![],
        vec![],
    );
    let create_both = h.create_entry_function(
        &acc,
        MemberId::from_str("0x1::effect_order::create_both").unwrap(),
        vec![],
        vec![],
    );

    let mut statuses = h.run_block(vec![warm_up, create_both]);
    assert_eq!(statuses.len(), 2);
    assert_success!(statuses[0].clone());
    statuses.pop().unwrap()
}

#[test]
fn test_failed_effects_status_is_independent_of_module_load_order() {
    let a_first = run_with_load_order("effect_order_a");
    let b_first = run_with_load_order("effect_order_b");

    assert_eq!(a_first, b_first);
    // Resources are processed in StructTag order, and `0x1::effect_order_a::A` sorts first.
    assert_eq!(
        a_first,
        TransactionStatus::Keep(ExecutionStatus::MiscellaneousError(Some(
            StatusCode::TOO_MANY_DELAYED_FIELDS
        )))
    );
}
