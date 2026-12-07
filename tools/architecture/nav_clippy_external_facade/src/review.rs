//! Compiler-visible review fixtures. This module is not linted.
//! The consumer probes import its public aliases.
pub use client::io;

pub mod external_client_io_alias {
    pub type Probe = client::io::ClientProt;
}

pub mod external_client_root_alias {
    pub type Probe = client::CheatAdmission;
}

pub use nav_clippy_external_facade::Alias as BareAlias;

pub mod external_box_alias_limit {
    pub type Probe = nav_clippy_external_facade::BoxAlias;
}

pub mod r1_a_root_glob {
    pub use client::io::*;
    pub type Probe = client_prot::ClientProt;
}

pub mod r1_b_prelude_glob {
    pub use client::io;
    pub mod prelude {
        pub use crate::*;
    }
    pub type Probe = prelude::io::client_prot::ClientProt;
}

pub mod r1_c_root_alias {
    pub use client::io as wire;
    pub type Probe = wire::client_prot::ClientProt;
}

pub mod n1_alias_of_alias {
    pub use client::io as wire;
    pub mod m {
        pub use super::wire as w2;
    }
    pub type Probe = m::w2::client_prot::ClientProt;
}

pub mod n2_self_glob_in_reexported_module {
    pub mod outer {
        pub mod inner {
            pub mod client_prot {
                pub type ClientProt = client::io::client_prot::ClientProt;
            }
        }
        pub use self::inner::*;
    }
    pub use outer as facade;
    pub type Probe = facade::client_prot::ClientProt;
}

pub mod n3_nested_public_modules {
    pub mod a {
        pub mod b {
            pub use client::io::*;
        }
    }
    pub use a as x;
    pub type Probe = x::b::client_prot::ClientProt;
}

pub mod n4_glob_of_module_alias {
    pub use client::io as wire;
    pub mod p {
        pub use super::wire::*;
    }
    pub type Probe = p::client_prot::ClientProt;
}

pub mod n5_group_self_rename {
    pub use client::io::{self as wire};
    pub type Probe = wire::client_prot::ClientProt;
}

pub mod n6_crate_root_alias {
    pub use crate as root;
    pub use client::io;
    pub type Probe = root::io::client_prot::ClientProt;
}

pub mod n7_super_alias {
    pub use client::io;
    pub mod m {
        pub use super::io as wire;
    }
    pub type Probe = m::wire::client_prot::ClientProt;
}

pub mod n8_cross_crate_alias {
    pub use client as c;
    pub type Probe = c::io::client_prot::ClientProt;
}

pub mod n9_cross_crate_glob {
    pub use ::client::*;
    pub type Probe = io::client_prot::ClientProt;
}

pub mod n10_glob_copies_alias {
    pub use client::io;
    pub mod a {
        pub use crate::io as wire;
    }
    pub use a::*;
    pub type Probe = wire::client_prot::ClientProt;
}

pub mod n11_pub_extern_crate_alias {
    pub extern crate client as c;
    pub type Probe = c::io::client_prot::ClientProt;
}

pub mod n12_pub_extern_crate_self_alias {
    pub use client::io;
    pub extern crate self as me;
    pub type Probe = me::io::client_prot::ClientProt;
}

pub mod t0_pub_use_type {
    pub use client::io::client_prot::ClientProt as Prot;
    pub type Probe = Prot;
}

pub mod t1_pub_type_alias {
    pub type Prot = client::io::client_prot::ClientProt;
}

pub mod t2_cross_crate_type_alias {
    pub type Prot = client::io::client_prot::ClientProt;
}

pub mod m1_item_macro_reexport {
    macro_rules! reexport {
        () => {
            pub use client::io as wire;
        };
    }
    reexport!();
    pub type Probe = wire::client_prot::ClientProt;
}

pub mod m2_include_reexport {
    include!("m2.rs");
    pub type Probe = wire::client_prot::ClientProt;
}

pub use client as client_alias;
#[macro_export]
macro_rules! m3_exported_type {
    () => {
        $crate::client_alias::io::client_prot::ClientProt
    };
}
pub mod m3_exported_macro {
    pub type Probe = crate::m3_exported_type!();
}

pub mod e1_nested_extern_crate {
    pub mod m {
        pub extern crate client;
        pub type Probe = client::io::client_prot::ClientProt;
    }
}

pub mod e3_leading_absolute_alias {
    pub use ::client as c2;
    pub type Probe = c2::io::client_prot::ClientProt;
}

pub mod e4_private_extern_crate_prefix {
    extern crate client as c;
    pub use c::io as wire;
}

pub mod g0_plain_alias {
    pub type W = client::io::client_prot::ClientProt;
}

pub mod g1_box_argument {
    pub type W = Box<client::io::client_prot::ClientProt>;
}

pub mod g2_option_argument {
    pub type W = Option<client::io::client_prot::ClientProt>;
}

pub mod g3_generic_default {
    pub type W<T = client::io::client_prot::ClientProt> = Vec<T>;
}

pub mod g4_dyn_trait_argument {
    pub type W = Box<dyn api::interact::Driver>;
}

pub mod g5_reference_alias {
    pub type W = &'static client::io::client_prot::ClientProt;
}

pub mod g6_private_module_reexport {
    mod m {
        pub type X = client::io::client_prot::ClientProt;
    }
    pub use m::X as Y;
}

pub mod g7_alias_chain {
    pub type A = client::io::client_prot::ClientProt;
    pub type B = A;
}

pub mod g8_associated_type_projection {
    pub struct X;
    pub trait T {
        type A;
    }
    impl T for X {
        type A = api::prot::Send;
    }
}

pub mod g9_harmless_alias {
    pub type W = Vec<u8>;
}

pub mod g7a_bare_alias_chain {
    pub type A = client::io::client_prot::ClientProt;
    pub type B = A;
}

pub mod g7b_use_of_alias {
    pub type A = client::io::client_prot::ClientProt;
    pub use A as C;
}

pub mod g7c_self_alias_control {
    pub type A = client::io::client_prot::ClientProt;
    pub type B = self::A;
}

pub mod g7d_use_alias_control {
    pub use client::io::client_prot::ClientProt as A;
    pub use A as C;
}

pub mod s1_shadowed_thread_local {
    macro_rules! thread_local {
        () => {
            pub use client::io as wire;
        };
    }
    thread_local!();
    pub type Probe = wire::client_prot::ClientProt;
}

pub mod s2_shadowed_include {
    macro_rules! include {
        ($file:literal) => {
            pub use client::io as wire;
        };
    }
    include!("not-read.rs");
    pub type Probe = wire::client_prot::ClientProt;
}

#[macro_export]
macro_rules! s3_reexport_macro {
    () => {
        pub use client::io as wire;
    };
}
pub mod s3_macro_alias {
    pub use crate::s3_reexport_macro as thread_local;
    thread_local!();
    pub type Probe = wire::client_prot::ClientProt;
}

pub mod i1_std_include {
    std::include!("i1.rs");
    pub type Probe = wire::client_prot::ClientProt;
}

pub mod i2_core_include {
    core::include!("i2.rs");
    pub type Probe = wire::client_prot::ClientProt;
}

pub mod i3_nested_include {
    pub mod inner {
        include!("i3.rs");
    }
    pub type Probe = inner::Prot;
}

pub mod i4_non_path_include {
    include!("i4.rs");
}

pub mod i5_included_item_macro {
    macro_rules! other {
        () => {
            pub type Probe = client::io::client_prot::ClientProt;
        };
    }
    include!("i5.rs");
}

pub mod a1_pub_module_alias {
    pub use client::io as wire;
    pub type W = Option<wire::client_prot::ClientProt>;
}

pub mod a2_private_module_alias {
    use client::io as cio;
    pub type W = Box<cio::client_prot::ClientProt>;
}

pub mod a3_private_alias_of_reexport {
    mod a {
        pub use client::io::client_prot;
    }
    use a::client_prot as cp;
    pub type W = Box<cp::ClientProt>;
}

pub mod a4_restricted_module_import {
    mod a {
        pub(crate) use client::io::client_prot;
    }
    pub type W = a::client_prot::ClientProt;
}

pub mod a5_restricted_import_public_use {
    mod a {
        pub(crate) use client::io::client_prot;
    }
    pub use a::client_prot::ClientProt as P;
}

pub mod a6_parent_glob_type_alias {
    use client::io::*;
    pub type W = client_prot::ClientProt;
}

pub mod a7_parent_glob_pub_use {
    use client::io::*;
    pub use client_prot::ClientProt as P;
}

pub mod a8_bare_item_from_glob {
    use client::io::client_prot::*;
    pub type W = ClientProt;
}

pub mod a9_self_item_from_glob {
    use client::io::client_prot::*;
    pub type W = self::ClientProt;
}

pub mod b4_value_only_control {
    pub type W = [u8; crate::review_seed::io::client_prot::N];
}

pub mod c1_module_alias_with_box {
    pub mod inner {
        pub type W = Box<client::io::client_prot::ClientProt>;
    }
    pub use inner as facade;
}

pub mod c2_module_alias_chain {
    pub mod inner {
        pub type W = Option<client::io::client_prot::ClientProt>;
    }
    pub use facade::W as X;
    pub use inner as facade;
}

pub mod c3_glob_generic_default {
    mod inner {
        pub type W<T = client::io::client_prot::ClientProt> = Vec<T>;
    }
    pub use inner::*;
}

pub mod c4_facade_reexport {
    mod inner {
        pub type W = (client::io::client_prot::ClientProt, u8);
    }
    pub mod facade {
        pub use super::inner::W;
    }
}

pub mod d1_private_alias_step {
    type A = client::io::client_prot::ClientProt;
    pub type B = Box<A>;
}

pub mod d2_restricted_alias_step {
    pub(crate) type A = client::io::client_prot::ClientProt;
    pub type B = A;
}

pub mod d3_nested_module_shadow {
    pub mod a {}
    pub mod outer {
        pub mod a {
            pub type X = client::io::client_prot::ClientProt;
        }
        pub type W = a::X;
    }
}

pub mod d4_raw_crate_identifier {
    pub type W = r#client::io::client_prot::ClientProt;
}

pub mod d5_raw_crate_reexport {
    pub use r#client::io as wire;
    pub type W = wire::client_prot::ClientProt;
}

pub mod d6_raw_planner_path {
    pub type W = r#client::io::client_prot::ClientProt;
}

pub mod d7_raw_macro_identifier {
    macro_rules! r#thread_local {
        () => {
            pub use client::io as wire;
        };
    }
    thread_local!();
    pub type W = wire::client_prot::ClientProt;
}

pub mod d8_alias_where_clause {
    #[expect(
        type_alias_bounds,
        reason = "this probe reproduces the reviewed type-alias where clause"
    )]
    pub type W<T>
    where
        T: crate::review_seed::io::client_prot::Act,
    = Vec<T>;
}

pub mod d9_extern_crate_rename {
    extern crate client as c;
    pub type W = Box<c::io::client_prot::ClientProt>;
}

pub mod d10_dyn_associated_type {
    pub trait Tr {
        type A;
    }
    pub type W = Box<dyn Tr<A = client::io::client_prot::ClientProt>>;
}
