// Copyright © Aptos Foundation
// SPDX-License-Identifier: Apache-2.0

//! This module defines the miscellaneous gas parameters, currently only including the
//! ones related to definition of abstract value size.

use crate::{
    gas_schedule::VMGasParameters,
    traits::{FromOnChainGasSchedule, InitialGasSchedule, ToOnChainGasSchedule},
};
use aptos_gas_algebra::{AbstractValueSize, AbstractValueSizePerArg};
use move_binary_format::file_format_common::bcs_size_of_byte_array;
use move_core_types::{
    account_address::AccountAddress, gas_algebra::NumArgs, u256::U256, vm_status::StatusCode,
};
use move_vm_types::{
    delayed_values::delayed_field_id::{DelayedFieldID, ExtractWidth},
    natives::function::{PartialVMError, PartialVMResult},
    values::DEFAULT_MAX_VM_VALUE_NESTED_DEPTH,
    views::{ValueView, ValueVisitor},
};
use std::collections::BTreeMap;

crate::gas_schedule::macros::define_gas_parameters!(
    AbstractValueSizeGasParameters,
    "misc.abs_val",
    VMGasParameters => .misc.abs_val,
    [
        // abstract value size
        [u8: AbstractValueSize, "u8", 40],
        [u16: AbstractValueSize, { 5.. => "u16" }, 40],
        [u32: AbstractValueSize, { 5.. => "u32" }, 40],
        [u64: AbstractValueSize, "u64", 40],
        [u128: AbstractValueSize, "u128", 40],
        [u256: AbstractValueSize, { 5.. => "u256" }, 40],
        [bool: AbstractValueSize, "bool", 40],
        [address: AbstractValueSize, "address", 40],
        [struct_: AbstractValueSize, "struct", 40],
        [vector: AbstractValueSize, "vector", 40],
        [reference: AbstractValueSize, "reference", 40],
        [per_u8_packed: AbstractValueSizePerArg, "per_u8_packed", 1],
        [per_u16_packed: AbstractValueSizePerArg, { 5.. => "per_u16_packed" }, 2],
        [per_u32_packed: AbstractValueSizePerArg, { 5.. => "per_u32_packed" }, 4],
        [per_u64_packed: AbstractValueSizePerArg, "per_u64_packed", 8],
        [
            per_u128_packed: AbstractValueSizePerArg,
            "per_u128_packed",
            16
        ],
        [per_u256_packed: AbstractValueSizePerArg, { 5.. => "per_u256_packed" }, 32],
        [
            per_bool_packed: AbstractValueSizePerArg,
            "per_bool_packed",
            1
        ],
        [
            per_address_packed: AbstractValueSizePerArg,
            "per_address_packed",
            32
        ],
    ]
);

struct DerefVisitor<V> {
    inner: V,
    offset: usize,
}

impl<V> DerefVisitor<V>
where
    V: ValueVisitor,
{
    pub fn new(visitor: V) -> Self {
        Self {
            inner: visitor,
            offset: 0,
        }
    }

    pub fn into_inner(self) -> V {
        self.inner
    }
}

macro_rules! deref_visitor_delegate_simple {
    ($([$fn: ident, $ty: ty $(,)?]),+ $(,)?) => {
        $(
            #[inline]
            fn $fn(&mut self, depth: u64, val: $ty) -> PartialVMResult<()> {
                self.inner.$fn(depth - self.offset as u64, val)?;
                Ok(())
            }
        )*
    };
}

impl<V> ValueVisitor for DerefVisitor<V>
where
    V: ValueVisitor,
{
    deref_visitor_delegate_simple!(
        [visit_delayed, DelayedFieldID],
        [visit_u8, u8],
        [visit_u16, u16],
        [visit_u32, u32],
        [visit_u64, u64],
        [visit_u128, u128],
        [visit_u256, U256],
        [visit_bool, bool],
        [visit_address, AccountAddress],
        [visit_vec_u8, &[u8]],
        [visit_vec_u64, &[u64]],
        [visit_vec_u128, &[u128]],
        [visit_vec_bool, &[bool]],
        [visit_vec_address, &[AccountAddress]],
    );

    #[inline]
    fn visit_struct(&mut self, depth: u64, len: usize) -> PartialVMResult<bool> {
        self.inner.visit_struct(depth - self.offset as u64, len)
    }

    #[inline]
    fn visit_vec(&mut self, depth: u64, len: usize) -> PartialVMResult<bool> {
        self.inner.visit_vec(depth - self.offset as u64, len)
    }

    #[inline]
    fn visit_ref(&mut self, depth: u64, _is_global: bool) -> PartialVMResult<bool> {
        assert_eq!(depth, 0, "There shouldn't be inner refs");
        self.offset = 1;
        Ok(true)
    }

    #[inline]
    fn visit_closure(&mut self, depth: u64, len: usize) -> PartialVMResult<bool> {
        self.inner.visit_closure(depth, len)
    }
}

/// Checks that the provided depth is not too deep. Used to bound recursion, preventing stack from
/// overflowing.
macro_rules! check_depth_impl {
    () => {
        fn check_depth(&self, depth: u64) -> PartialVMResult<()> {
            if self
                .max_value_nest_depth
                .map_or(false, |max_value_nest_depth| depth > max_value_nest_depth)
            {
                return Err(PartialVMError::new(StatusCode::VM_MAX_VALUE_DEPTH_REACHED));
            }
            Ok(())
        }
    };
}

struct AbstractValueSizeVisitor<'a> {
    feature_version: u64,
    params: &'a AbstractValueSizeGasParameters,
    size: AbstractValueSize,
    max_value_nest_depth: Option<u64>,
}

impl<'a> AbstractValueSizeVisitor<'a> {
    check_depth_impl!();

    fn new(params: &'a AbstractValueSizeGasParameters, feature_version: u64) -> Self {
        Self {
            feature_version,
            params,
            size: 0.into(),
            max_value_nest_depth: Some(DEFAULT_MAX_VM_VALUE_NESTED_DEPTH),
        }
    }

    fn finish(self) -> AbstractValueSize {
        self.size
    }
}

impl ValueVisitor for AbstractValueSizeVisitor<'_> {
    #[inline]
    fn visit_delayed(&mut self, depth: u64, _id: DelayedFieldID) -> PartialVMResult<()> {
        self.check_depth(depth)?;
        self.size += self.params.u64;
        Ok(())
    }

    #[inline]
    fn visit_u8(&mut self, depth: u64, _val: u8) -> PartialVMResult<()> {
        self.check_depth(depth)?;
        self.size += self.params.u8;
        Ok(())
    }

    #[inline]
    fn visit_u16(&mut self, depth: u64, _val: u16) -> PartialVMResult<()> {
        self.check_depth(depth)?;
        self.size += self.params.u16;
        Ok(())
    }

    #[inline]
    fn visit_u32(&mut self, depth: u64, _val: u32) -> PartialVMResult<()> {
        self.check_depth(depth)?;
        self.size += self.params.u32;
        Ok(())
    }

    #[inline]
    fn visit_u64(&mut self, depth: u64, _val: u64) -> PartialVMResult<()> {
        self.check_depth(depth)?;
        self.size += self.params.u64;
        Ok(())
    }

    #[inline]
    fn visit_u128(&mut self, depth: u64, _val: u128) -> PartialVMResult<()> {
        self.check_depth(depth)?;
        self.size += self.params.u128;
        Ok(())
    }

    #[inline]
    fn visit_u256(&mut self, depth: u64, _val: U256) -> PartialVMResult<()> {
        self.check_depth(depth)?;
        self.size += self.params.u256;
        Ok(())
    }

    #[inline]
    fn visit_bool(&mut self, depth: u64, _val: bool) -> PartialVMResult<()> {
        self.check_depth(depth)?;
        self.size += self.params.bool;
        Ok(())
    }

    #[inline]
    fn visit_address(&mut self, depth: u64, _val: AccountAddress) -> PartialVMResult<()> {
        self.check_depth(depth)?;
        self.size += self.params.address;
        Ok(())
    }

    #[inline]
    fn visit_struct(&mut self, depth: u64, _len: usize) -> PartialVMResult<bool> {
        self.check_depth(depth)?;
        self.size += self.params.struct_;
        Ok(true)
    }

    #[inline]
    fn visit_closure(&mut self, depth: u64, _len: usize) -> PartialVMResult<bool> {
        self.check_depth(depth)?;
        // TODO(#15664): introduce a dedicated gas parameter?
        self.size += self.params.struct_;
        Ok(true)
    }

    #[inline]
    fn visit_vec(&mut self, depth: u64, _len: usize) -> PartialVMResult<bool> {
        self.check_depth(depth)?;
        self.size += self.params.vector;
        Ok(true)
    }

    #[inline]
    fn visit_vec_u8(&mut self, depth: u64, vals: &[u8]) -> PartialVMResult<()> {
        self.check_depth(depth)?;
        let mut size = self.params.per_u8_packed * NumArgs::new(vals.len() as u64);
        if self.feature_version >= 3 {
            size += self.params.vector;
        }
        self.size += size;
        Ok(())
    }

    #[inline]
    fn visit_vec_u16(&mut self, depth: u64, vals: &[u16]) -> PartialVMResult<()> {
        self.check_depth(depth)?;
        self.size +=
            self.params.vector + self.params.per_u16_packed * NumArgs::new(vals.len() as u64);
        Ok(())
    }

    #[inline]
    fn visit_vec_u32(&mut self, depth: u64, vals: &[u32]) -> PartialVMResult<()> {
        self.check_depth(depth)?;
        self.size +=
            self.params.vector + self.params.per_u32_packed * NumArgs::new(vals.len() as u64);
        Ok(())
    }

    #[inline]
    fn visit_vec_u64(&mut self, depth: u64, vals: &[u64]) -> PartialVMResult<()> {
        self.check_depth(depth)?;
        let mut size = self.params.per_u64_packed * NumArgs::new(vals.len() as u64);
        if self.feature_version >= 3 {
            size += self.params.vector;
        }
        self.size += size;
        Ok(())
    }

    #[inline]
    fn visit_vec_u128(&mut self, depth: u64, vals: &[u128]) -> PartialVMResult<()> {
        self.check_depth(depth)?;
        let mut size = self.params.per_u128_packed * NumArgs::new(vals.len() as u64);
        if self.feature_version >= 3 {
            size += self.params.vector;
        }
        self.size += size;
        Ok(())
    }

    #[inline]
    fn visit_vec_u256(&mut self, depth: u64, vals: &[U256]) -> PartialVMResult<()> {
        self.check_depth(depth)?;
        self.size +=
            self.params.vector + self.params.per_u256_packed * NumArgs::new(vals.len() as u64);
        Ok(())
    }

    #[inline]
    fn visit_vec_bool(&mut self, depth: u64, vals: &[bool]) -> PartialVMResult<()> {
        self.check_depth(depth)?;
        let mut size = self.params.per_bool_packed * NumArgs::new(vals.len() as u64);
        if self.feature_version >= 3 {
            size += self.params.vector;
        }
        self.size += size;
        Ok(())
    }

    #[inline]
    fn visit_vec_address(&mut self, depth: u64, vals: &[AccountAddress]) -> PartialVMResult<()> {
        self.check_depth(depth)?;
        let mut size = self.params.per_address_packed * NumArgs::new(vals.len() as u64);
        if self.feature_version >= 3 {
            size += self.params.vector;
        }
        self.size += size;
        Ok(())
    }

    #[inline]
    fn visit_ref(&mut self, depth: u64, _is_global: bool) -> PartialVMResult<bool> {
        self.check_depth(depth)?;
        self.size += self.params.reference;
        Ok(false)
    }
}

/// Width, in serialized bytes, of a delayed numeric field holding a `u64`.
const DELAYED_U64_WIDTH: u32 = 8;
/// Width, in serialized bytes, of a delayed numeric field holding a `u128`.
const DELAYED_U128_WIDTH: u32 = 16;

/// Prices a value for the flag-226 traversal charge (METER_VALUE_GRAPH_TRAVERSALS).
///
/// The result must be the same whether the value was built by block execution, where a delayed
/// field is an opaque `DelayedFieldID`, or by simulation and view functions, where it is the
/// plain Move value, so that every node and every execution path charges the same amount. It
/// differs from `AbstractValueSizeVisitor` in three ways:
/// - `vector<u16>`, `vector<u32>` and `vector<u256>` are priced at their packed rates, also when
///   they sit behind a reference (the legacy dereferencing visitor does not forward them);
/// - a packed `vector<u8>` of length `n` costs `per_u8_packed * (bcs_size_of_byte_array(n) - 1)`
///   instead of `per_u8_packed * n`. This is the same for `n <= 127`, and it makes the payload of
///   the two byte vectors of a derived string add up to its serialized width minus two;
/// - a delayed field is priced by the logical value it stands for, which is recovered from its
///   serialized width: width 8 is a `u64`, width 16 is a `u128` and any other width is a
///   `DerivedStringSnapshot` (the outer struct, the `String` struct, and two packed byte
///   vectors). Numeric widths come from the layout and derived string widths are at least 22
///   (see `types/src/delayed_fields.rs`), so the width identifies the kind. The kind is exact
///   for IDs read from storage too, because the exchanged width equals the stored width.
///
/// Only the flag-226 charge sites use it; the legacy size functions are unchanged.
struct TraversalSizeVisitor<'a> {
    inner: AbstractValueSizeVisitor<'a>,
    /// Size the value behind a reference: the root reference is not priced and the referent is
    /// moved to depth 0, as `DerefVisitor` does for the legacy charges.
    dereference_root: bool,
    offset: u64,
}

impl<'a> TraversalSizeVisitor<'a> {
    fn new(
        params: &'a AbstractValueSizeGasParameters,
        feature_version: u64,
        dereference_root: bool,
    ) -> Self {
        Self {
            inner: AbstractValueSizeVisitor::new(params, feature_version),
            dereference_root,
            offset: 0,
        }
    }

    #[inline]
    fn depth(&self, depth: u64) -> u64 {
        depth.saturating_sub(self.offset)
    }

    fn finish(self) -> AbstractValueSize {
        self.inner.finish()
    }
}

macro_rules! traversal_visitor_delegate {
    ($([$fn: ident, $ty: ty $(,)?]),+ $(,)?) => {
        $(
            #[inline]
            fn $fn(&mut self, depth: u64, val: $ty) -> PartialVMResult<()> {
                let depth = self.depth(depth);
                self.inner.$fn(depth, val)
            }
        )*
    };
}

impl ValueVisitor for TraversalSizeVisitor<'_> {
    traversal_visitor_delegate!(
        [visit_u8, u8],
        [visit_u16, u16],
        [visit_u32, u32],
        [visit_u64, u64],
        [visit_u128, u128],
        [visit_u256, U256],
        [visit_bool, bool],
        [visit_address, AccountAddress],
        [visit_vec_u16, &[u16]],
        [visit_vec_u32, &[u32]],
        [visit_vec_u64, &[u64]],
        [visit_vec_u128, &[u128]],
        [visit_vec_u256, &[U256]],
        [visit_vec_bool, &[bool]],
        [visit_vec_address, &[AccountAddress]],
    );

    #[inline]
    fn visit_delayed(&mut self, depth: u64, id: DelayedFieldID) -> PartialVMResult<()> {
        // The kind is read from the width: if the width formulas in `types/src/delayed_fields.rs`
        // or the numeric widths change, update `delayed_field_widths_identify_their_kind` in
        // `aptos-aggregator/src/types.rs` and this dispatch together.
        let depth = self.depth(depth);
        let width = id.extract_width();
        let params = self.inner.params;
        match width {
            DELAYED_U64_WIDTH => {
                self.inner.check_depth(depth)?;
                self.inner.size += params.u64;
            },
            DELAYED_U128_WIDTH => {
                self.inner.check_depth(depth)?;
                self.inner.size += params.u128;
            },
            _ => {
                // A derived string: struct { String { bytes: vector<u8> }, padding: vector<u8> }.
                // Its deepest node, the `bytes` vector, is two levels below the outer struct.
                self.inner.check_depth(depth.saturating_add(2))?;
                let mut size = params.struct_ + params.struct_;
                if self.inner.feature_version >= 3 {
                    size += params.vector + params.vector;
                }
                // The two byte vectors together serialize to `width - 2` payload bytes, whatever
                // the split between the string and the padding.
                size += params.per_u8_packed * NumArgs::new(width.saturating_sub(2) as u64);
                self.inner.size += size;
            },
        }
        Ok(())
    }

    #[inline]
    fn visit_vec_u8(&mut self, depth: u64, vals: &[u8]) -> PartialVMResult<()> {
        let depth = self.depth(depth);
        self.inner.check_depth(depth)?;
        let payload = bcs_size_of_byte_array(vals.len()) - 1;
        let mut size = self.inner.params.per_u8_packed * NumArgs::new(payload as u64);
        if self.inner.feature_version >= 3 {
            size += self.inner.params.vector;
        }
        self.inner.size += size;
        Ok(())
    }

    #[inline]
    fn visit_struct(&mut self, depth: u64, len: usize) -> PartialVMResult<bool> {
        let depth = self.depth(depth);
        self.inner.visit_struct(depth, len)
    }

    #[inline]
    fn visit_closure(&mut self, depth: u64, len: usize) -> PartialVMResult<bool> {
        let depth = self.depth(depth);
        self.inner.visit_closure(depth, len)
    }

    #[inline]
    fn visit_vec(&mut self, depth: u64, len: usize) -> PartialVMResult<bool> {
        let depth = self.depth(depth);
        self.inner.visit_vec(depth, len)
    }

    #[inline]
    fn visit_ref(&mut self, depth: u64, is_global: bool) -> PartialVMResult<bool> {
        if self.dereference_root && depth == 0 && self.offset == 0 {
            // The root reference itself is not priced; its referent is visited at depth 1.
            self.offset = 1;
            return Ok(true);
        }
        let depth = self.depth(depth);
        self.inner.visit_ref(depth, is_global)
    }
}

impl AbstractValueSizeGasParameters {
    /// Calculates the abstract size of the given value.
    pub fn abstract_value_size(
        &self,
        val: impl ValueView,
        feature_version: u64,
    ) -> PartialVMResult<AbstractValueSize> {
        let mut visitor = AbstractValueSizeVisitor::new(self, feature_version);
        val.visit(&mut visitor)?;
        Ok(visitor.finish())
    }

    /// Calculates the abstract size of the given value.
    /// If the value is a reference, then the size of the value behind it will be returned.
    pub fn abstract_value_size_dereferenced(
        &self,
        val: impl ValueView,
        feature_version: u64,
    ) -> PartialVMResult<AbstractValueSize> {
        let mut visitor = DerefVisitor::new(AbstractValueSizeVisitor::new(self, feature_version));
        val.visit(&mut visitor)?;
        Ok(visitor.into_inner().finish())
    }

    /// Flag-226 traversal size of an owned value. Delayed fields are priced by their logical
    /// kind and packed vectors by their packed rates; see `TraversalSizeVisitor`.
    pub fn abstract_value_size_for_traversal(
        &self,
        val: impl ValueView,
        feature_version: u64,
    ) -> PartialVMResult<AbstractValueSize> {
        let mut visitor = TraversalSizeVisitor::new(self, feature_version, false);
        val.visit(&mut visitor)?;
        Ok(visitor.finish())
    }

    /// Flag-226 traversal size of the value behind a reference. The referent is sized from
    /// depth 0 whatever kind of reference points at it.
    pub fn abstract_value_size_dereferenced_for_traversal(
        &self,
        val: impl ValueView,
        feature_version: u64,
    ) -> PartialVMResult<AbstractValueSize> {
        let mut visitor = TraversalSizeVisitor::new(self, feature_version, true);
        val.visit(&mut visitor)?;
        Ok(visitor.finish())
    }
}

impl AbstractValueSizeGasParameters {
    pub fn abstract_stack_size(
        &self,
        val: impl ValueView,
        feature_version: u64,
    ) -> PartialVMResult<AbstractValueSize> {
        struct Visitor<'a> {
            feature_version: u64,
            params: &'a AbstractValueSizeGasParameters,
            res: Option<AbstractValueSize>,
            max_value_nest_depth: Option<u64>,
        }

        impl Visitor<'_> {
            check_depth_impl!();
        }

        impl ValueVisitor for Visitor<'_> {
            #[inline]
            fn visit_delayed(&mut self, depth: u64, _val: DelayedFieldID) -> PartialVMResult<()> {
                self.check_depth(depth)?;
                self.res = Some(self.params.u64);
                Ok(())
            }

            #[inline]
            fn visit_u8(&mut self, depth: u64, _val: u8) -> PartialVMResult<()> {
                self.check_depth(depth)?;
                self.res = Some(self.params.u8);
                Ok(())
            }

            #[inline]
            fn visit_u16(&mut self, depth: u64, _val: u16) -> PartialVMResult<()> {
                self.check_depth(depth)?;
                self.res = Some(self.params.u16);
                Ok(())
            }

            #[inline]
            fn visit_u32(&mut self, depth: u64, _val: u32) -> PartialVMResult<()> {
                self.check_depth(depth)?;
                self.res = Some(self.params.u32);
                Ok(())
            }

            #[inline]
            fn visit_u64(&mut self, depth: u64, _val: u64) -> PartialVMResult<()> {
                self.check_depth(depth)?;
                self.res = Some(self.params.u64);
                Ok(())
            }

            #[inline]
            fn visit_u128(&mut self, depth: u64, _val: u128) -> PartialVMResult<()> {
                self.check_depth(depth)?;
                self.res = Some(self.params.u128);
                Ok(())
            }

            #[inline]
            fn visit_u256(&mut self, depth: u64, _val: U256) -> PartialVMResult<()> {
                self.check_depth(depth)?;
                self.res = Some(self.params.u256);
                Ok(())
            }

            #[inline]
            fn visit_bool(&mut self, depth: u64, _val: bool) -> PartialVMResult<()> {
                self.check_depth(depth)?;
                self.res = Some(self.params.bool);
                Ok(())
            }

            #[inline]
            fn visit_address(&mut self, depth: u64, _val: AccountAddress) -> PartialVMResult<()> {
                self.check_depth(depth)?;
                self.res = Some(self.params.address);
                Ok(())
            }

            #[inline]
            fn visit_struct(&mut self, depth: u64, _len: usize) -> PartialVMResult<bool> {
                self.check_depth(depth)?;
                self.res = Some(self.params.struct_);
                Ok(false)
            }

            #[inline]
            fn visit_closure(&mut self, depth: u64, _len: usize) -> PartialVMResult<bool> {
                self.check_depth(depth)?;
                // TODO(#15664): introduce a dedicated gas parameter?
                self.res = Some(self.params.struct_);
                Ok(false)
            }

            #[inline]
            fn visit_vec(&mut self, depth: u64, _len: usize) -> PartialVMResult<bool> {
                self.check_depth(depth)?;
                self.res = Some(self.params.vector);
                Ok(false)
            }

            #[inline]
            fn visit_ref(&mut self, depth: u64, _is_global: bool) -> PartialVMResult<bool> {
                self.check_depth(depth)?;
                self.res = Some(self.params.reference);
                Ok(false)
            }

            // TODO(Gas): The following function impls are necessary due to a bug upstream.
            //            Remove them once the bug is fixed.
            #[inline]
            fn visit_vec_u8(&mut self, depth: u64, vals: &[u8]) -> PartialVMResult<()> {
                if self.feature_version < 3 {
                    self.res = Some(0.into());
                } else {
                    self.visit_vec(depth, vals.len())?;
                }
                Ok(())
            }

            #[inline]
            fn visit_vec_u16(&mut self, depth: u64, vals: &[u16]) -> PartialVMResult<()> {
                self.visit_vec(depth, vals.len())?;
                Ok(())
            }

            #[inline]
            fn visit_vec_u32(&mut self, depth: u64, vals: &[u32]) -> PartialVMResult<()> {
                self.visit_vec(depth, vals.len())?;
                Ok(())
            }

            #[inline]
            fn visit_vec_u64(&mut self, depth: u64, vals: &[u64]) -> PartialVMResult<()> {
                if self.feature_version < 3 {
                    self.res = Some(0.into());
                } else {
                    self.visit_vec(depth, vals.len())?;
                }
                Ok(())
            }

            #[inline]
            fn visit_vec_u128(&mut self, depth: u64, vals: &[u128]) -> PartialVMResult<()> {
                if self.feature_version < 3 {
                    self.res = Some(0.into());
                } else {
                    self.visit_vec(depth, vals.len())?;
                }
                Ok(())
            }

            #[inline]
            fn visit_vec_u256(&mut self, depth: u64, vals: &[U256]) -> PartialVMResult<()> {
                self.visit_vec(depth, vals.len())?;
                Ok(())
            }

            #[inline]
            fn visit_vec_bool(&mut self, depth: u64, vals: &[bool]) -> PartialVMResult<()> {
                if self.feature_version < 3 {
                    self.res = Some(0.into());
                } else {
                    self.visit_vec(depth, vals.len())?;
                }
                Ok(())
            }

            #[inline]
            fn visit_vec_address(
                &mut self,
                depth: u64,
                vals: &[AccountAddress],
            ) -> PartialVMResult<()> {
                if self.feature_version < 3 {
                    self.res = Some(0.into());
                } else {
                    self.visit_vec(depth, vals.len())?;
                }
                Ok(())
            }
        }

        let mut visitor = Visitor {
            feature_version,
            params: self,
            res: None,
            max_value_nest_depth: Some(DEFAULT_MAX_VM_VALUE_NESTED_DEPTH),
        };
        val.visit(&mut visitor)?;
        visitor.res.ok_or_else(|| {
            PartialVMError::new_invariant_violation("Visitor should have set the `res` value")
        })
    }

    pub fn abstract_packed_size(&self, val: impl ValueView) -> PartialVMResult<AbstractValueSize> {
        self.abstract_packed_size_impl(val, false)
    }

    /// Like [`Self::abstract_packed_size`], except that a delayed-field ID is priced as the
    /// whole-value walk prices it (`u64`), not as a packed `u64`.
    ///
    /// Used by the vector hooks of the memory tracker under `METER_VALUE_GRAPH_TRAVERSALS`, so
    /// that an ID occupying a vector slot is debited and credited at the same price in
    /// incremental accounting (pack, push, pop, unpack) as in the whole-value walks that
    /// charge a resource load and release a dropped value.
    pub fn abstract_packed_size_delayed_as_slot(
        &self,
        val: impl ValueView,
    ) -> PartialVMResult<AbstractValueSize> {
        self.abstract_packed_size_impl(val, true)
    }

    fn abstract_packed_size_impl(
        &self,
        val: impl ValueView,
        delayed_as_slot: bool,
    ) -> PartialVMResult<AbstractValueSize> {
        struct Visitor<'a> {
            params: &'a AbstractValueSizeGasParameters,
            res: Option<AbstractValueSize>,
            max_value_nest_depth: Option<u64>,
            delayed_as_slot: bool,
        }

        impl Visitor<'_> {
            check_depth_impl!();
        }

        impl ValueVisitor for Visitor<'_> {
            #[inline]
            fn visit_delayed(&mut self, depth: u64, _val: DelayedFieldID) -> PartialVMResult<()> {
                self.check_depth(depth)?;
                self.res = Some(
                    if self.delayed_as_slot {
                        self.params.u64
                    } else {
                        self.params.per_u64_packed * NumArgs::from(1)
                    },
                );
                Ok(())
            }

            #[inline]
            fn visit_u8(&mut self, depth: u64, _val: u8) -> PartialVMResult<()> {
                self.check_depth(depth)?;
                self.res = Some(self.params.per_u8_packed * NumArgs::from(1));
                Ok(())
            }

            #[inline]
            fn visit_u16(&mut self, depth: u64, _val: u16) -> PartialVMResult<()> {
                self.check_depth(depth)?;
                self.res = Some(self.params.per_u16_packed * NumArgs::from(1));
                Ok(())
            }

            #[inline]
            fn visit_u32(&mut self, depth: u64, _val: u32) -> PartialVMResult<()> {
                self.check_depth(depth)?;
                self.res = Some(self.params.per_u32_packed * NumArgs::from(1));
                Ok(())
            }

            #[inline]
            fn visit_u64(&mut self, depth: u64, _val: u64) -> PartialVMResult<()> {
                self.check_depth(depth)?;
                self.res = Some(self.params.per_u64_packed * NumArgs::from(1));
                Ok(())
            }

            #[inline]
            fn visit_u128(&mut self, depth: u64, _val: u128) -> PartialVMResult<()> {
                self.check_depth(depth)?;
                self.res = Some(self.params.per_u128_packed * NumArgs::from(1));
                Ok(())
            }

            #[inline]
            fn visit_u256(&mut self, depth: u64, _val: U256) -> PartialVMResult<()> {
                self.check_depth(depth)?;
                self.res = Some(self.params.per_u256_packed * NumArgs::from(1));
                Ok(())
            }

            #[inline]
            fn visit_bool(&mut self, depth: u64, _val: bool) -> PartialVMResult<()> {
                self.check_depth(depth)?;
                self.res = Some(self.params.per_bool_packed * NumArgs::from(1));
                Ok(())
            }

            #[inline]
            fn visit_address(&mut self, depth: u64, _val: AccountAddress) -> PartialVMResult<()> {
                self.check_depth(depth)?;
                self.res = Some(self.params.per_address_packed * NumArgs::from(1));
                Ok(())
            }

            #[inline]
            fn visit_struct(&mut self, depth: u64, _len: usize) -> PartialVMResult<bool> {
                self.check_depth(depth)?;
                self.res = Some(self.params.struct_);
                Ok(false)
            }

            #[inline]
            fn visit_closure(&mut self, depth: u64, _len: usize) -> PartialVMResult<bool> {
                self.check_depth(depth)?;
                // TODO(#15664): introduce a dedicated gas parameter?
                self.res = Some(self.params.struct_);
                Ok(false)
            }

            #[inline]
            fn visit_vec(&mut self, depth: u64, _len: usize) -> PartialVMResult<bool> {
                self.check_depth(depth)?;
                self.res = Some(self.params.vector);
                Ok(false)
            }

            #[inline]
            fn visit_ref(&mut self, depth: u64, _is_global: bool) -> PartialVMResult<bool> {
                // TODO(Gas): This should be unreachable...
                //            See if we can handle this in a more graceful way.
                self.check_depth(depth)?;
                self.res = Some(self.params.reference);
                Ok(false)
            }

            // TODO(Gas): The following function impls are necessary due to a bug upstream.
            //            Remove them once the bug is fixed.
            #[inline]
            fn visit_vec_u8(&mut self, depth: u64, vals: &[u8]) -> PartialVMResult<()> {
                self.visit_vec(depth, vals.len())?;
                Ok(())
            }

            #[inline]
            fn visit_vec_u16(&mut self, depth: u64, vals: &[u16]) -> PartialVMResult<()> {
                self.visit_vec(depth, vals.len())?;
                Ok(())
            }

            #[inline]
            fn visit_vec_u32(&mut self, depth: u64, vals: &[u32]) -> PartialVMResult<()> {
                self.visit_vec(depth, vals.len())?;
                Ok(())
            }

            #[inline]
            fn visit_vec_u64(&mut self, depth: u64, vals: &[u64]) -> PartialVMResult<()> {
                self.visit_vec(depth, vals.len())?;
                Ok(())
            }

            #[inline]
            fn visit_vec_u128(&mut self, depth: u64, vals: &[u128]) -> PartialVMResult<()> {
                self.visit_vec(depth, vals.len())?;
                Ok(())
            }

            fn visit_vec_u256(&mut self, depth: u64, vals: &[U256]) -> PartialVMResult<()> {
                self.visit_vec(depth, vals.len())?;
                Ok(())
            }

            #[inline]
            fn visit_vec_bool(&mut self, depth: u64, vals: &[bool]) -> PartialVMResult<()> {
                self.visit_vec(depth, vals.len())?;
                Ok(())
            }

            #[inline]
            fn visit_vec_address(
                &mut self,
                depth: u64,
                vals: &[AccountAddress],
            ) -> PartialVMResult<()> {
                self.visit_vec(depth, vals.len())?;
                Ok(())
            }
        }

        let mut visitor = Visitor {
            params: self,
            res: None,
            max_value_nest_depth: Some(DEFAULT_MAX_VM_VALUE_NESTED_DEPTH),
            delayed_as_slot,
        };
        val.visit(&mut visitor)?;
        visitor.res.ok_or_else(|| {
            PartialVMError::new_invariant_violation("Visitor should have set the `res` value")
        })
    }

    pub fn abstract_value_size_stack_and_heap(
        &self,
        val: impl ValueView,
        feature_version: u64,
    ) -> PartialVMResult<(AbstractValueSize, AbstractValueSize)> {
        let stack_size = self.abstract_stack_size(&val, feature_version)?;
        let abs_size = self.abstract_value_size(val, feature_version)?;
        let heap_size = abs_size.checked_sub(stack_size).unwrap_or_else(|| 0.into());

        Ok((stack_size, heap_size))
    }

    pub fn abstract_heap_size(
        &self,
        val: impl ValueView,
        feature_version: u64,
    ) -> PartialVMResult<AbstractValueSize> {
        let stack_size = self.abstract_stack_size(&val, feature_version)?;
        let abs_size = self.abstract_value_size(val, feature_version)?;

        Ok(abs_size.checked_sub(stack_size).unwrap_or_else(|| 0.into()))
    }
}

/// Miscellaneous gas parameters.
#[derive(Debug, Clone)]
pub struct MiscGasParameters {
    pub abs_val: AbstractValueSizeGasParameters,
}

impl FromOnChainGasSchedule for MiscGasParameters {
    fn from_on_chain_gas_schedule(
        gas_schedule: &BTreeMap<String, u64>,
        feature_version: u64,
    ) -> Result<Self, String> {
        Ok(Self {
            abs_val: FromOnChainGasSchedule::from_on_chain_gas_schedule(
                gas_schedule,
                feature_version,
            )?,
        })
    }
}

impl ToOnChainGasSchedule for MiscGasParameters {
    fn to_on_chain_gas_schedule(&self, feature_version: u64) -> Vec<(String, u64)> {
        self.abs_val.to_on_chain_gas_schedule(feature_version)
    }
}

impl MiscGasParameters {
    pub fn zeros() -> Self {
        Self {
            abs_val: AbstractValueSizeGasParameters::zeros(),
        }
    }
}

impl InitialGasSchedule for MiscGasParameters {
    fn initial() -> Self {
        Self {
            abs_val: InitialGasSchedule::initial(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{traits::InitialGasSchedule, LATEST_GAS_FEATURE_VERSION};
    use move_vm_types::{
        delayed_values::derived_string_snapshot::bytes_and_width_to_derived_string_struct,
        values::{Locals, Struct, Value},
    };

    const V: u64 = LATEST_GAS_FEATURE_VERSION;

    fn params() -> AbstractValueSizeGasParameters {
        // Distinct prices so that mixing up two kinds is visible.
        let mut p = AbstractValueSizeGasParameters::initial();
        p.u8 = 3.into();
        p.u16 = 5.into();
        p.u32 = 7.into();
        p.u64 = 11.into();
        p.u128 = 13.into();
        p.u256 = 17.into();
        p.struct_ = 19.into();
        p.vector = 23.into();
        p.reference = 29.into();
        p.per_u8_packed = 2.into();
        p.per_u16_packed = 31.into();
        p.per_u32_packed = 37.into();
        p.per_u256_packed = 41.into();
        p
    }

    fn owned(p: &AbstractValueSizeGasParameters, v: &Value) -> u64 {
        u64::from(p.abstract_value_size_for_traversal(v, V).unwrap())
    }

    fn deref(p: &AbstractValueSizeGasParameters, v: &Value) -> u64 {
        u64::from(
            p.abstract_value_size_dereferenced_for_traversal(v, V)
                .unwrap(),
        )
    }

    fn borrow(v: Value) -> (Locals, Value) {
        let mut locals = Locals::new(1);
        locals.store_loc(0, v, false).unwrap();
        let r = locals.borrow_loc(0).unwrap();
        (locals, r)
    }

    fn id(width: u32) -> Value {
        Value::delayed_value(DelayedFieldID::new_with_width(7, width))
    }

    fn plain_derived(string_len: usize, width: usize) -> Value {
        bytes_and_width_to_derived_string_struct(vec![b'a'; string_len], width).unwrap()
    }

    fn wrap(mut v: Value, levels: usize) -> Value {
        for _ in 0..levels {
            v = Value::struct_(Struct::pack(vec![v]));
        }
        v
    }

    #[test]
    fn packed_u16_u32_u256_vectors_are_priced_packed() {
        let p = params();
        for n in [0usize, 1, 5, 300] {
            let n64 = n as u64;
            let v16 = Value::vector_u16(vec![1u16; n]);
            let v32 = Value::vector_u32(vec![1u32; n]);
            let v256 = Value::vector_u256(vec![U256::one(); n]);
            assert_eq!(owned(&p, &v16), 23 + 31 * n64);
            assert_eq!(owned(&p, &v32), 23 + 37 * n64);
            assert_eq!(owned(&p, &v256), 23 + 41 * n64);

            // Behind a reference, with the referent at depth 0.
            for v in [v16, v32, v256] {
                let want = owned(&p, &v);
                let (_locals, r) = borrow(v);
                assert_eq!(deref(&p, &r), want);
            }
        }

        // Nested: a vector of packed vectors and a struct holding them.
        let nested = Value::vector_for_testing_only(vec![
            Value::vector_u16(vec![1u16; 3]),
            Value::vector_u16(vec![]),
        ]);
        assert_eq!(owned(&p, &nested), 23 + (23 + 31 * 3) + 23);
        let make = || {
            Value::struct_(Struct::pack(vec![
                Value::vector_u32(vec![1u32; 2]),
                Value::vector_u256(vec![U256::one(); 2]),
            ]))
        };
        assert_eq!(owned(&p, &make()), 19 + (23 + 37 * 2) + (23 + 41 * 2));
        let (_locals, r) = borrow(make());
        assert_eq!(deref(&p, &r), 19 + (23 + 37 * 2) + (23 + 41 * 2));
    }

    #[test]
    fn legacy_functions_are_unchanged() {
        let p = params();
        // The legacy dereferencing visitor still prices these three vectors per element; the
        // traversal mode is separate.
        let (_l, r) = borrow(Value::vector_u16(vec![1u16; 4]));
        assert_eq!(
            u64::from(p.abstract_value_size_dereferenced(&r, V).unwrap()),
            23 + 5 * 4
        );
        let (_l, r) = borrow(Value::vector_u256(vec![U256::one(); 4]));
        assert_eq!(
            u64::from(p.abstract_value_size_dereferenced(&r, V).unwrap()),
            23 + 17 * 4
        );
        // The legacy owned size does price them packed.
        let v = Value::vector_u32(vec![1u32; 4]);
        assert_eq!(
            u64::from(p.abstract_value_size(&v, V).unwrap()),
            23 + 37 * 4
        );
        // The legacy byte vector rule: one unit per byte, however long.
        let v = Value::vector_u8(vec![0u8; 200]);
        assert_eq!(
            u64::from(p.abstract_value_size(&v, V).unwrap()),
            23 + 2 * 200
        );
        // Legacy ignores the delayed width.
        assert_eq!(
            u64::from(p.abstract_value_size(&id(16), V).unwrap()),
            u64::from(p.u64)
        );
        // Stack size of a delayed field is the legacy u64 price.
        assert_eq!(
            u64::from(p.abstract_stack_size(&id(16), V).unwrap()),
            u64::from(p.u64)
        );
    }

    #[test]
    fn byte_vector_pays_the_length_prefix_beyond_127() {
        let p = params();
        for (n, payload) in [
            (0usize, 0u64),
            (1, 1),
            (127, 127),
            (128, 129),
            (16383, 16384),
            (16384, 16386),
        ] {
            let v = Value::vector_u8(vec![0u8; n]);
            assert_eq!(owned(&p, &v), 23 + 2 * payload, "n = {n}");
            let (_l, r) = borrow(v);
            assert_eq!(deref(&p, &r), 23 + 2 * payload, "ref n = {n}");
        }
        // Before gas feature version 3 a packed byte vector has no header.
        let v = Value::vector_u8(vec![0u8; 128]);
        assert_eq!(
            u64::from(p.abstract_value_size_for_traversal(&v, 2).unwrap()),
            2 * 129
        );
    }

    #[test]
    fn delayed_fields_are_priced_by_width() {
        let p = params();
        assert_eq!(owned(&p, &id(8)), 11);
        assert_eq!(owned(&p, &id(16)), 13);
        // A derived string of width w: two structs, two byte-vector headers, w - 2 payload bytes.
        for w in [22u32, 23, 100, 129, 133, 500] {
            assert_eq!(
                owned(&p, &id(w)),
                2 * 19 + 2 * 23 + 2 * (w as u64 - 2),
                "w={w}"
            );
        }
        // Before gas feature version 3 there are no byte-vector headers.
        assert_eq!(
            u64::from(p.abstract_value_size_for_traversal(&id(22), 2).unwrap()),
            2 * 19 + 2 * 20
        );

        // The ID prices like the plain graph it stands for, for every split of the width between
        // the string and its padding.
        for (string_len, width) in [
            (3usize, 22usize),
            (5, 22),
            (20, 22),
            (111, 133),
            (130, 133),
            (125, 133),
            (126, 133),
            (127, 133),
            (127, 130),
            (128, 140),
            (130, 140),
        ] {
            let plain = plain_derived(string_len, width);
            assert_eq!(
                owned(&p, &plain),
                owned(&p, &id(width as u32)),
                "len {string_len} width {width}"
            );
        }
    }

    #[test]
    fn numeric_delayed_fields_match_their_plain_value() {
        let p = params();
        // u64 and u128 have different prices here, so a mixed-up kind would show.
        assert_ne!(u64::from(p.u64), u64::from(p.u128));
        let agg64 = Value::struct_(Struct::pack(vec![Value::u64(5), Value::u64(9)]));
        let agg64_id = Value::struct_(Struct::pack(vec![id(8), Value::u64(9)]));
        assert_eq!(owned(&p, &agg64), owned(&p, &agg64_id));
        let snap128 = Value::struct_(Struct::pack(vec![Value::u128(5)]));
        let snap128_id = Value::struct_(Struct::pack(vec![id(16)]));
        assert_eq!(owned(&p, &snap128), owned(&p, &snap128_id));
        // Through a reference as well.
        let (_a, r1) = borrow(agg64);
        let (_b, r2) = borrow(agg64_id);
        assert_eq!(deref(&p, &r1), deref(&p, &r2));
    }

    #[test]
    fn depth_limit_is_the_same_for_ids_and_plain_values() {
        let p = params();
        let max = DEFAULT_MAX_VM_VALUE_NESTED_DEPTH as usize;
        let mut saw_ok = false;
        let mut saw_err = false;
        for levels in (max - 6)..=(max + 2) {
            for (width, string_len) in [(22usize, 3usize), (140, 120)] {
                let with_id = wrap(id(width as u32), levels);
                let plain = wrap(plain_derived(string_len, width), levels);
                let a = p.abstract_value_size_for_traversal(&with_id, V);
                let b = p.abstract_value_size_for_traversal(&plain, V);
                assert_eq!(a.is_err(), b.is_err(), "levels {levels} width {width}");
                if let (Ok(a), Ok(b)) = (a, b) {
                    assert_eq!(a, b);
                    saw_ok = true;
                } else {
                    saw_err = true;
                }
                // And behind a reference, which normalizes the referent to depth 0.
                let (_l1, r1) = borrow(wrap(id(width as u32), levels));
                let (_l2, r2) = borrow(wrap(plain_derived(string_len, width), levels));
                let a = p.abstract_value_size_dereferenced_for_traversal(&r1, V);
                let b = p.abstract_value_size_dereferenced_for_traversal(&r2, V);
                assert_eq!(a.is_err(), b.is_err(), "ref levels {levels} width {width}");
            }
        }
        assert!(saw_ok && saw_err);

        // The derived string's deepest node is two levels below the ID: with the ID at depth
        // `max - 2` it fits, one deeper it does not.
        assert!(p
            .abstract_value_size_for_traversal(&wrap(id(22), max - 2), V)
            .is_ok());
        assert!(p
            .abstract_value_size_for_traversal(&wrap(id(22), max - 1), V)
            .is_err());
        // A numeric ID is a leaf at its own depth.
        assert!(p
            .abstract_value_size_for_traversal(&wrap(id(8), max), V)
            .is_ok());
        assert!(p
            .abstract_value_size_for_traversal(&wrap(id(8), max + 1), V)
            .is_err());
    }

    #[test]
    fn indexed_reference_to_a_delayed_field_is_sized_like_the_plain_graph() {
        let p = params();
        // An ID inside a struct is borrowed through an indexed reference; the plain derived
        // string behind a container reference. Both present the referent at depth 1, which is
        // normalized to 0, so they size the same and neither is near the depth limit.
        for (width, string_len) in [(22usize, 3usize), (140, 120), (133, 111)] {
            let (_l1, outer_id) = borrow(Value::struct_(Struct::pack(vec![id(width as u32)])));
            let id_field = outer_id
                .value_as::<move_vm_types::values::StructRef>()
                .unwrap()
                .borrow_field(0)
                .unwrap();
            let (_l2, plain) = borrow(plain_derived(string_len, width));
            assert_eq!(deref(&p, &id_field), deref(&p, &plain), "width {width}");
            assert_eq!(deref(&p, &id_field), owned(&p, &id(width as u32)));
        }
        for (width, units) in [(8u32, 11u64), (16, 13)] {
            let (_l, outer) = borrow(Value::struct_(Struct::pack(vec![id(width)])));
            let field = outer
                .value_as::<move_vm_types::values::StructRef>()
                .unwrap()
                .borrow_field(0)
                .unwrap();
            assert_eq!(deref(&p, &field), units);
        }
    }

    #[test]
    fn reference_kinds_size_the_referent_from_depth_zero() {
        let p = params();
        let inner = || {
            Value::struct_(Struct::pack(vec![
                Value::vector_u8(vec![1, 2, 3]),
                Value::u64(1),
            ]))
        };
        let want = owned(&p, &inner());
        // Container reference.
        let (_l, r) = borrow(inner());
        assert_eq!(deref(&p, &r), want);
        // Reference to a struct field that is itself a struct: borrowing it yields a container
        // reference, as a struct is a container.
        let outer = Value::struct_(Struct::pack(vec![inner()]));
        let (_l, outer_ref) = borrow(outer);
        let sref = outer_ref
            .value_as::<move_vm_types::values::StructRef>()
            .unwrap();
        let field = sref.borrow_field(0).unwrap();
        assert_eq!(deref(&p, &field), want);
        // Reference to a scalar field: this one is an indexed reference.
        let two = Value::struct_(Struct::pack(vec![Value::u64(1), Value::u8(2)]));
        let (_l, two_ref) = borrow(two);
        let sref = two_ref
            .value_as::<move_vm_types::values::StructRef>()
            .unwrap();
        assert_eq!(deref(&p, &sref.borrow_field(0).unwrap()), 11);
        assert_eq!(deref(&p, &sref.borrow_field(1).unwrap()), 3);
        // A deep referent sizes the same through either kind of reference as owned.
        let max = DEFAULT_MAX_VM_VALUE_NESTED_DEPTH as usize;
        let deepest = wrap(Value::u8(1), max);
        assert!(p.abstract_value_size_for_traversal(&deepest, V).is_ok());
        let (_l, r) = borrow(wrap(Value::u8(1), max));
        assert!(p
            .abstract_value_size_dereferenced_for_traversal(&r, V)
            .is_ok());
    }

    #[test]
    fn indexed_reference_is_sized_from_the_referent_not_from_its_position() {
        use move_vm_types::values::StructRef;
        let p = params();
        let max = DEFAULT_MAX_VM_VALUE_NESTED_DEPTH as usize;
        // The same leaf, `levels` structs deep, borrowed field by field down to an indexed
        // reference. As an owned value the leaf is past the depth limit (a derived string needs
        // two more levels than its ID); through the reference only the referent is sized, from
        // depth 0, so it sizes like the leaf on its own.
        let leaf = |kind: u8| match kind {
            0 => id(22),
            1 => id(8),
            _ => Value::u8(1),
        };
        for (kind, levels, owned_fails) in [
            (0u8, max - 1, true),
            (0, max - 2, false),
            (1, max + 1, true),
            (2, max + 1, true),
        ] {
            let want = owned(&p, &leaf(kind));
            assert_eq!(
                p.abstract_value_size_for_traversal(&wrap(leaf(kind), levels), V)
                    .is_err(),
                owned_fails,
                "kind {kind} levels {levels}"
            );
            let (_l, outer) = borrow(wrap(leaf(kind), levels));
            let mut sref = outer.value_as::<StructRef>().unwrap();
            for _ in 1..levels {
                sref = sref
                    .borrow_field(0)
                    .unwrap()
                    .value_as::<StructRef>()
                    .unwrap();
            }
            let field = sref.borrow_field(0).unwrap();
            assert_eq!(deref(&p, &field), want, "levels {levels}");
        }
    }

    #[test]
    fn a_delayed_field_in_a_vector_slot_is_sized_like_the_whole_walk_prices_it() {
        let p = params();
        let packed = |v: &Value| u64::from(p.abstract_packed_size(v).unwrap());
        let slot = |v: &Value| u64::from(p.abstract_packed_size_delayed_as_slot(v).unwrap());
        // The ID differs: 8 packed, 40 as a slot, the price of the whole walk of a vector.
        let walk = u64::from(p.abstract_value_size(&id(22), V).unwrap());
        assert_eq!(walk, u64::from(p.u64));
        assert_eq!(packed(&id(22)), packed(&Value::u64(1)));
        assert_ne!(packed(&id(22)), walk);
        assert_eq!(slot(&id(22)), walk);
        // Every other value keeps its packed size.
        for v in [
            Value::u8(1),
            Value::u64(1),
            Value::u128(1),
            Value::bool(true),
            Value::vector_u8(vec![1, 2]),
            plain_derived(3, 22),
            Value::struct_(Struct::pack(vec![Value::u64(1)])),
        ] {
            assert_eq!(slot(&v), packed(&v));
        }
    }
}
