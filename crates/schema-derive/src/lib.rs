//! Derives for phane's format schema: the Rust types are the schema.
//!
//! `#[derive(Schema)]` on a struct generates its `Default`, a `KEY_*` constant
//! per property, and `phane_format::schema::Schema` (field metadata, get/set by
//! property key, set from directory JSON). `#[derive(SchemaEnum)]` makes an
//! enum a property value (a stable id on the wire, a name in JSON).
//!
//! Struct attributes, `#[schema(...)]`:
//! - `type_key = N`: an object type (absent: a group, embedded with `flatten`)
//! - `name = "..."`: the type's name in JSON (default: the struct's name)
//! - `parent = "A|B"`: the types an object of this type may be a child of
//!
//! Field attributes, `#[schema(...)]`:
//! - `flatten`: embeds a group's properties
//! - `key = N`: the property key (required otherwise)
//! - `name = "..."`: the JSON name (default: the field's name)
//! - `default = expr`: the default value (default: `Default::default()`)
//! - `editor`: editor-only, never exported to `.phane`
//! - `animatable`: a Track may target it
//! - `refers = "A|B"`: an object reference (`u32`) to one of these types
//! - `accessor = "f32x2"`: an accessor reference; components `|`-separated, then `x` dimensions
//! - `property = "field"`: holds the key (`u32`) of an animatable property of
//!   the object that `field` (a reference of this type) points to; named in JSON
//! - `optional`: with `refers` or `accessor`, `u32::MAX` means none

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Expr, Fields, LitInt, LitStr, parse_macro_input};

#[derive(Default)]
struct FieldAttrs {
    flatten: bool,
    key: Option<u32>,
    name: Option<String>,
    default: Option<Expr>,
    editor: bool,
    animatable: bool,
    refers: Option<String>,
    accessor: Option<String>,
    property: Option<String>,
    optional: bool,
}

fn field_attrs(field: &syn::Field) -> syn::Result<FieldAttrs> {
    let mut attrs = FieldAttrs::default();
    for attr in field.attrs.iter().filter(|a| a.path().is_ident("schema")) {
        attr.parse_nested_meta(|meta| {
            let ident = meta
                .path
                .get_ident()
                .map(|i| i.to_string())
                .unwrap_or_default();
            match ident.as_str() {
                "flatten" => attrs.flatten = true,
                "editor" => attrs.editor = true,
                "animatable" => attrs.animatable = true,
                "property" => attrs.property = Some(meta.value()?.parse::<LitStr>()?.value()),
                "optional" => attrs.optional = true,
                "key" => attrs.key = Some(meta.value()?.parse::<LitInt>()?.base10_parse()?),
                "name" => attrs.name = Some(meta.value()?.parse::<LitStr>()?.value()),
                "default" => attrs.default = Some(meta.value()?.parse::<Expr>()?),
                "refers" => attrs.refers = Some(meta.value()?.parse::<LitStr>()?.value()),
                "accessor" => attrs.accessor = Some(meta.value()?.parse::<LitStr>()?.value()),
                other => return Err(meta.error(format!("unknown schema attribute `{other}`"))),
            }
            Ok(())
        })?;
    }
    Ok(attrs)
}

#[proc_macro_derive(Schema, attributes(schema))]
pub fn derive_schema(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    schema(&input)
        .unwrap_or_else(|e| e.to_compile_error())
        .into()
}

fn schema(input: &DeriveInput) -> syn::Result<Tokens> {
    let ident = &input.ident;
    let mut type_key: Option<u32> = None;
    let mut type_name = ident.to_string();
    let mut parents: Vec<String> = Vec::new();
    for attr in input.attrs.iter().filter(|a| a.path().is_ident("schema")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("type_key") {
                type_key = Some(meta.value()?.parse::<LitInt>()?.base10_parse()?);
            } else if meta.path.is_ident("name") {
                type_name = meta.value()?.parse::<LitStr>()?.value();
            } else if meta.path.is_ident("parent") {
                parents = split(&meta.value()?.parse::<LitStr>()?.value());
            } else {
                return Err(meta.error("unknown schema attribute"));
            }
            Ok(())
        })?;
    }
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new_spanned(ident, "Schema derives on structs"));
    };
    let fields: Vec<&syn::Field> = match &data.fields {
        Fields::Named(named) => named.named.iter().collect(),
        Fields::Unit => Vec::new(),
        Fields::Unnamed(_) => {
            return Err(syn::Error::new_spanned(ident, "Schema needs named fields"));
        }
    };

    let mut defaults = Vec::new();
    let mut consts = Vec::new();
    let mut field_defs = Vec::new();
    let mut get_arms = Vec::new();
    let mut get_json_arms = Vec::new();
    let mut set_arms = Vec::new();
    let mut json_arms = Vec::new();
    let mut group_get = Vec::new();
    let mut group_get_json = Vec::new();
    let mut group_set = Vec::new();
    let mut group_json = Vec::new();
    let mut group_fields = Vec::new();

    let mut keys_by_name = std::collections::HashMap::new();
    for field in &fields {
        if let (Some(ident), Some(key)) = (&field.ident, field_attrs(field)?.key) {
            keys_by_name.insert(ident.to_string(), key);
        }
    }

    for field in &fields {
        let name = field.ident.as_ref().expect("named field");
        let ty = &field.ty;
        let a = field_attrs(field)?;
        let default = match &a.default {
            Some(expr) => quote!(#expr),
            None => quote!(::core::default::Default::default()),
        };
        defaults.push(quote!(#name: #default));
        if a.flatten {
            group_fields.push(quote!(<#ty as crate::schema::Schema>::fields(out);));
            group_get.push(quote!(if let Some(v) = crate::schema::Schema::get(&self.#name, key) { return Some(v); }));
            group_get_json.push(quote!(if let Some(v) = crate::schema::Schema::get_json(&self.#name, key) { return Some(v); }));
            group_set.push(quote!(if crate::schema::Schema::set(&mut self.#name, key, value)? { return Ok(true); }));
            group_json.push(quote!(if crate::schema::Schema::set_json(&mut self.#name, json_name, json, context)? { return Ok(true); }));
            continue;
        }
        let key = a.key.ok_or_else(|| {
            syn::Error::new_spanned(name, "a schema field needs `key = N` or `flatten`")
        })?;
        let json_name = a.name.clone().unwrap_or_else(|| name.to_string());
        let const_name = format_ident!("KEY_{}", name.to_string().to_uppercase());
        consts.push(quote!(pub const #const_name: u32 = #key;));
        let (editor, animatable, optional) = (a.editor, a.animatable, a.optional);
        let (role, decode) = if let Some(refers) = &a.refers {
            let types = split(refers);
            (
                quote!(crate::schema::Role::Reference { types: &[#(#types),*], optional: #optional }),
                quote!(context.reference(#key, json)?),
            )
        } else if let Some(spec) = &a.accessor {
            let (components, dimensions) =
                accessor_spec(spec).map_err(|e| syn::Error::new_spanned(name, e))?;
            let components: Vec<Tokens> = components
                .iter()
                .map(|c| {
                    let variant = format_ident!("{}", c);
                    quote!(crate::ComponentType::#variant)
                })
                .collect();
            (
                quote!(crate::schema::Role::Accessor { components: &[#(#components),*], dimensions: #dimensions, optional: #optional }),
                quote!(context.accessor(json, &[#(#components),*], #dimensions)?),
            )
        } else if let Some(target) = &a.property {
            let target_key = *keys_by_name
                .get(target)
                .ok_or_else(|| syn::Error::new_spanned(name, format!("no field `{target}` with a key")))?;
            (
                quote!(crate::schema::Role::Property { target: #target_key }),
                quote!(context.property(#key, #target_key, json)?),
            )
        } else {
            (
                quote!(crate::schema::Role::Plain),
                quote!(<#ty as crate::schema::FieldValue>::from_json(json)?),
            )
        };
        field_defs.push(quote!(out.push(crate::schema::FieldDef {
            key: #key,
            name: #json_name,
            backing: <#ty as crate::schema::FieldValue>::BACKING,
            editor: #editor,
            animatable: #animatable,
            role: #role,
        });));
        get_arms.push(quote!(#key => Some(crate::schema::FieldValue::to_value(&self.#name)),));
        get_json_arms.push(quote!(#key => Some(crate::schema::FieldValue::to_json(&self.#name)),));
        set_arms.push(quote!(#key => { self.#name = crate::schema::FieldValue::from_value(value)?; Ok(true) }));
        json_arms.push(quote!(#json_name => { self.#name = #decode; Ok(true) }));
    }

    let type_key_tokens = match type_key {
        Some(k) => quote!(Some(#k)),
        None => quote!(None),
    };
    Ok(quote! {
        impl ::core::default::Default for #ident {
            fn default() -> Self {
                Self { #(#defaults),* }
            }
        }

        impl #ident {
            #(#consts)*
        }

        impl crate::schema::Schema for #ident {
            const TYPE_KEY: Option<u32> = #type_key_tokens;
            const TYPE_NAME: &'static str = #type_name;
            const PARENTS: &'static [&'static str] = &[#(#parents),*];

            fn fields(out: &mut Vec<crate::schema::FieldDef>) {
                #(#group_fields)*
                #(#field_defs)*
            }

            fn get(&self, key: u32) -> Option<crate::schema::Value> {
                #[allow(clippy::match_single_binding)]
                match key {
                    #(#get_arms)*
                    _ => {
                        #(#group_get)*
                        None
                    }
                }
            }

            fn get_json(&self, key: u32) -> Option<::serde_json::Value> {
                #[allow(clippy::match_single_binding)]
                match key {
                    #(#get_json_arms)*
                    _ => {
                        #(#group_get_json)*
                        None
                    }
                }
            }

            fn set(&mut self, key: u32, value: &crate::schema::Value) -> Result<bool, crate::FormatError> {
                #[allow(clippy::match_single_binding)]
                match key {
                    #(#set_arms)*
                    _ => {
                        #(#group_set)*
                        Ok(false)
                    }
                }
            }

            fn set_json(
                &mut self,
                json_name: &str,
                json: &::serde_json::Value,
                context: &mut dyn crate::schema::JsonContext,
            ) -> Result<bool, crate::FormatError> {
                #[allow(unused_variables, clippy::match_single_binding)]
                match json_name {
                    #(#json_arms)*
                    _ => {
                        #(#group_json)*
                        Ok(false)
                    }
                }
            }
        }
    })
}

fn split(list: &str) -> Vec<String> {
    list.split('|')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// "u16|u32x1" -> (["U16", "U32"], 1)
fn accessor_spec(spec: &str) -> Result<(Vec<String>, u8), String> {
    let (components, dimensions) = spec
        .rsplit_once('x')
        .ok_or_else(|| format!("accessor `{spec}` needs `<components>x<dimensions>`"))?;
    let dimensions: u8 = dimensions
        .parse()
        .map_err(|_| format!("bad accessor dimensions in `{spec}`"))?;
    let components = split(components)
        .into_iter()
        .map(|c| match c.as_str() {
            "f32" => Ok("F32".to_string()),
            "u32" => Ok("U32".to_string()),
            "u16" => Ok("U16".to_string()),
            "u8" => Ok("U8".to_string()),
            "u8n" => Ok("U8Normalized".to_string()),
            other => Err(format!("unknown accessor component `{other}`")),
        })
        .collect::<Result<_, _>>()?;
    Ok((components, dimensions))
}

#[proc_macro_derive(SchemaEnum, attributes(schema))]
pub fn derive_schema_enum(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    schema_enum(&input)
        .unwrap_or_else(|e| e.to_compile_error())
        .into()
}

fn schema_enum(input: &DeriveInput) -> syn::Result<Tokens> {
    let ident = &input.ident;
    let Data::Enum(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            ident,
            "SchemaEnum derives on enums",
        ));
    };
    let mut to_id = Vec::new();
    let mut from_id = Vec::new();
    let mut to_name = Vec::new();
    let mut from_name = Vec::new();
    let mut names = Vec::new();
    for variant in &data.variants {
        let v = &variant.ident;
        let mut id: Option<u64> = None;
        let mut name: Option<String> = None;
        for attr in variant.attrs.iter().filter(|a| a.path().is_ident("schema")) {
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("id") {
                    id = Some(meta.value()?.parse::<LitInt>()?.base10_parse()?);
                } else if meta.path.is_ident("name") {
                    name = Some(meta.value()?.parse::<LitStr>()?.value());
                } else {
                    return Err(meta.error("unknown schema attribute"));
                }
                Ok(())
            })?;
        }
        let id =
            id.ok_or_else(|| syn::Error::new_spanned(v, "a SchemaEnum variant needs `id = N`"))?;
        let name = name.ok_or_else(|| {
            syn::Error::new_spanned(v, "a SchemaEnum variant needs `name = \"...\"`")
        })?;
        to_id.push(quote!(Self::#v => #id,));
        from_id.push(quote!(#id => Self::#v,));
        to_name.push(quote!(Self::#v => #name,));
        from_name.push(quote!(Some(#name) => Ok(Self::#v),));
        names.push(name);
    }
    let expected = names.join(", ");
    Ok(quote! {
        impl crate::schema::FieldValue for #ident {
            const BACKING: crate::keys::Backing = crate::keys::Backing::VarUint;

            fn to_value(&self) -> crate::schema::Value {
                crate::schema::Value::VarUint(match self { #(#to_id)* })
            }

            /// An id from a newer version falls back to the default.
            fn from_value(value: &crate::schema::Value) -> Result<Self, crate::FormatError> {
                match value {
                    crate::schema::Value::VarUint(id) => Ok(match id {
                        #(#from_id)*
                        _ => Self::default(),
                    }),
                    _ => Err(crate::FormatError::Malformed("an enum property has the wrong backing type")),
                }
            }

            fn from_json(json: &::serde_json::Value) -> Result<Self, crate::FormatError> {
                match json.as_str() {
                    #(#from_name)*
                    _ => Err(crate::FormatError::Directory(format!(
                        "expected one of {}, found {json}", #expected
                    ))),
                }
            }

            fn to_json(&self) -> ::serde_json::Value {
                ::serde_json::Value::String(match self { #(#to_name)* }.to_string())
            }
        }
    })
}
