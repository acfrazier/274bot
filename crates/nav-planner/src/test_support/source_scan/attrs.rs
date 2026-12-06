use syn::parse::Parser;
use syn::{Attribute, Item, Meta};

use super::Scope;

/// The attributes attached to a top-level item, empty for `Verbatim` items.
pub(super) fn item_attrs(item: &Item) -> &[Attribute] {
    match item {
        Item::Const(node) => &node.attrs,
        Item::Enum(node) => &node.attrs,
        Item::ExternCrate(node) => &node.attrs,
        Item::Fn(node) => &node.attrs,
        Item::ForeignMod(node) => &node.attrs,
        Item::Impl(node) => &node.attrs,
        Item::Macro(node) => &node.attrs,
        Item::Mod(node) => &node.attrs,
        _ => declared_item_attrs(item),
    }
}

/// The attributes of the declaration items `item_attrs` delegates to.
fn declared_item_attrs(item: &Item) -> &[Attribute] {
    match item {
        Item::Static(node) => &node.attrs,
        Item::Struct(node) => &node.attrs,
        Item::Trait(node) => &node.attrs,
        Item::TraitAlias(node) => &node.attrs,
        Item::Type(node) => &node.attrs,
        Item::Union(node) => &node.attrs,
        Item::Use(node) => &node.attrs,
        Item::Verbatim(_) => &[],
        _ => &[],
    }
}

pub(super) fn impl_item_attrs(item: &syn::ImplItem) -> &[Attribute] {
    match item {
        syn::ImplItem::Const(node) => &node.attrs,
        syn::ImplItem::Fn(node) => &node.attrs,
        syn::ImplItem::Type(node) => &node.attrs,
        syn::ImplItem::Macro(node) => &node.attrs,
        syn::ImplItem::Verbatim(_) => &[],
        _ => &[],
    }
}

pub(super) fn trait_item_attrs(item: &syn::TraitItem) -> &[Attribute] {
    match item {
        syn::TraitItem::Const(node) => &node.attrs,
        syn::TraitItem::Fn(node) => &node.attrs,
        syn::TraitItem::Type(node) => &node.attrs,
        syn::TraitItem::Macro(node) => &node.attrs,
        syn::TraitItem::Verbatim(_) => &[],
        _ => &[],
    }
}

pub(super) fn foreign_item_attrs(item: &syn::ForeignItem) -> &[Attribute] {
    match item {
        syn::ForeignItem::Fn(node) => &node.attrs,
        syn::ForeignItem::Static(node) => &node.attrs,
        syn::ForeignItem::Type(node) => &node.attrs,
        syn::ForeignItem::Macro(node) => &node.attrs,
        syn::ForeignItem::Verbatim(_) => &[],
        _ => &[],
    }
}

/// The scope an item compiles under: `cfg(test)` items are test scope,
/// everything else inherits the enclosing scope.
pub(super) fn scope_after_attrs(attrs: &[Attribute], inherited: Scope) -> Scope {
    if attrs.iter().any(is_test_cfg) {
        Scope::Test
    } else {
        inherited
    }
}

fn is_test_cfg(attr: &Attribute) -> bool {
    let Meta::List(cfg) = &attr.meta else {
        return false;
    };
    if !cfg.path.is_ident("cfg") {
        return false;
    }
    parse_meta_list(&cfg.tokens).is_some_and(|items| items.iter().any(is_test_meta))
}

fn is_test_meta(meta: &Meta) -> bool {
    match meta {
        Meta::Path(path) => path.is_ident("test"),
        Meta::List(list) if list.path.is_ident("all") => {
            parse_meta_list(&list.tokens).is_some_and(|items| items.iter().any(is_test_meta))
        }
        _ => false,
    }
}

/// Parses a comma-separated `Meta` list, as `cfg(...)` and `all(...)` carry.
pub(super) fn parse_meta_list(
    tokens: &proc_macro2::TokenStream,
) -> Option<syn::punctuated::Punctuated<Meta, syn::Token![,]>> {
    let parser = syn::punctuated::Punctuated::<Meta, syn::Token![,]>::parse_terminated;
    parser.parse2(tokens.clone()).ok()
}
