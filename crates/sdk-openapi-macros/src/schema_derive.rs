//! `#[derive(OpenApiSchema)]` implementation for structs, unit-only enums, and
//! externally/internally tagged data enums with full OpenAPI 3.0.3 attributes.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::{
	Attribute, Data, DeriveInput, Expr, Fields, GenericArgument, Lit, Meta, PathArguments, Token,
	Type, Variant, parse_macro_input,
};

use crate::json::{JsonBuilder, JsonValueLit};

#[derive(Default)]
struct ContainerAttrs {
	rename: Option<String>,
	rename_all: Option<RenameAll>,
	title: Option<String>,
	description: Option<String>,
	deprecated: Option<bool>,
	tag: Option<String>,
	additional_properties: Option<bool>,
}

#[derive(Clone, Copy)]
enum RenameAll {
	Lowercase,
	Uppercase,
	SnakeCase,
	CamelCase,
}

impl RenameAll {
	fn parse(value: &str, span: proc_macro2::Span) -> syn::Result<Self> {
		match value {
			"lowercase" => Ok(Self::Lowercase),
			"UPPERCASE" => Ok(Self::Uppercase),
			"snake_case" => Ok(Self::SnakeCase),
			"camelCase" => Ok(Self::CamelCase),
			other => Err(syn::Error::new(
				span,
				format!(
					"unsupported rename_all `{other}`; expected lowercase, UPPERCASE, snake_case, or camelCase"
				),
			)),
		}
	}

	fn apply(self, input: &str) -> String {
		match self {
			Self::Lowercase => input.to_ascii_lowercase(),
			Self::Uppercase => input.to_ascii_uppercase(),
			Self::SnakeCase => to_snake_case(input),
			Self::CamelCase => to_camel_case(input),
		}
	}
}

#[derive(Default)]
struct FieldAttrs {
	rename: Option<String>,
	title: Option<String>,
	description: Option<String>,
	format: Option<String>,
	pattern: Option<String>,
	example: Option<JsonValueLit>,
	default: Option<JsonValueLit>,
	nullable: Option<bool>,
	read_only: Option<bool>,
	write_only: Option<bool>,
	deprecated: Option<bool>,
	min: Option<String>,
	max: Option<String>,
	exclusive_min: Option<bool>,
	exclusive_max: Option<bool>,
	multiple_of: Option<String>,
	min_length: Option<u64>,
	max_length: Option<u64>,
	min_items: Option<u64>,
	max_items: Option<u64>,
	unique_items: Option<bool>,
	additional_properties: Option<bool>,
	required: Option<bool>,
	skip: bool,
}

#[derive(Default)]
struct VariantAttrs {
	rename: Option<String>,
}

pub fn expand_derive_schema(input: TokenStream) -> TokenStream {
	let input = parse_macro_input!(input as DeriveInput);
	match expand_inner(&input) {
		Ok(tokens) => tokens.into(),
		Err(err) => err.to_compile_error().into(),
	}
}

/// Testable `proc_macro2` expansion entry point for `#[derive(OpenApiSchema)]`.
#[cfg(test)]
pub fn expand_derive_tokens(input: TokenStream2) -> syn::Result<TokenStream2> {
	let parsed: DeriveInput = syn::parse2(input)?;
	expand_inner(&parsed)
}

fn expand_inner(input: &DeriveInput) -> syn::Result<TokenStream2> {
	let container = parse_container_attrs(&input.attrs)?;
	let schema_name = container.rename.unwrap_or_else(|| input.ident.to_string());
	let doc_desc = container
		.description
		.or_else(|| extract_doc_comment(&input.attrs));

	let mut b = JsonBuilder::new();
	match &input.data {
		Data::Struct(data_struct) => match &data_struct.fields {
			Fields::Named(named) => {
				b.push_raw("{\"type\":\"object\"");
				write_container_meta(
					&mut b,
					container.title.as_deref(),
					doc_desc.as_deref(),
					container.deprecated,
				);
				b.push_raw(",\"properties\":{");
				let mut required = Vec::new();
				let mut first = true;
				for field in &named.named {
					let fattrs = parse_field_attrs(&field.attrs)?;
					if fattrs.skip {
						continue;
					}
					let Some(ref ident) = field.ident else {
						continue;
					};
					if !first {
						b.push_raw(",");
					}
					first = false;
					let raw_name = ident.to_string();
					let prop_name =
						fattrs
							.rename
							.as_deref()
							.map(str::to_owned)
							.unwrap_or_else(|| match container.rename_all {
								Some(rule) => rule.apply(&raw_name),
								None => raw_name,
							});
					b.push_json_str(&prop_name);
					b.push_raw(":");

					let (inner_ty, is_option) = unwrap_option(&field.ty);
					let desc = fattrs
						.description
						.clone()
						.or_else(|| extract_doc_comment(&field.attrs));
					write_type_schema(inner_ty, desc.as_deref(), &fattrs, &mut b)?;

					let is_req = fattrs.required.unwrap_or(!is_option);
					if is_req {
						required.push(prop_name);
					}
				}
				b.push_raw("}");
				if !required.is_empty() {
					b.push_raw(",\"required\":[");
					for (i, r) in required.iter().enumerate() {
						if i > 0 {
							b.push_raw(",");
						}
						b.push_json_str(r);
					}
					b.push_raw("]");
				}
				if let Some(ap) = container.additional_properties {
					b.push_raw(if ap {
						",\"additionalProperties\":true"
					} else {
						",\"additionalProperties\":false"
					});
				}
				b.push_raw("}");
			}
			_ => {
				return Err(syn::Error::new_spanned(
					&input.ident,
					"#[derive(OpenApiSchema)] only supports structs with named fields",
				));
			}
		},
		Data::Enum(data_enum) => {
			if data_enum.variants.is_empty() {
				return Err(syn::Error::new_spanned(
					&input.ident,
					"#[derive(OpenApiSchema)] does not support empty enums",
				));
			}
			let all_unit = data_enum
				.variants
				.iter()
				.all(|v| matches!(v.fields, Fields::Unit));

			if all_unit && container.tag.is_none() {
				b.push_raw("{\"type\":\"string\"");
				write_container_meta(
					&mut b,
					container.title.as_deref(),
					doc_desc.as_deref(),
					container.deprecated,
				);
				b.push_raw(",\"enum\":[");
				for (i, variant) in data_enum.variants.iter().enumerate() {
					let label = variant_label(variant, container.rename_all)?;
					if i > 0 {
						b.push_raw(",");
					}
					b.push_json_str(&label);
				}
				b.push_raw("]}");
			} else {
				write_data_enum(
					&data_enum.variants,
					container.rename_all,
					container.tag.as_deref(),
					container.title.as_deref(),
					doc_desc.as_deref(),
					container.deprecated,
					&mut b,
				)?;
			}
		}
		Data::Union(_) => {
			return Err(syn::Error::new_spanned(
				&input.ident,
				"#[derive(OpenApiSchema)] does not support unions",
			));
		}
	}

	let ident = &input.ident;
	let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
	let schema_json_expr = b.emit_static_str();

	Ok(quote! {
		impl #impl_generics ::sdk_firmware::net::http::openapi::OpenApiSchema for #ident #ty_generics #where_clause {
			const SCHEMA_NAME: &'static str = #schema_name;
			const SCHEMA_JSON: &'static str = #schema_json_expr;
		}
	})
}

fn write_container_meta(
	b: &mut JsonBuilder,
	title: Option<&str>,
	desc: Option<&str>,
	deprecated: Option<bool>,
) {
	if let Some(t) = title {
		b.push_raw(",\"title\":");
		b.push_json_str(t);
	}
	if let Some(d) = desc {
		b.push_raw(",\"description\":");
		b.push_json_str(d);
	}
	if let Some(dep) = deprecated {
		b.push_raw(if dep {
			",\"deprecated\":true"
		} else {
			",\"deprecated\":false"
		});
	}
}

fn variant_label(variant: &Variant, rename_all: Option<RenameAll>) -> syn::Result<String> {
	let vattrs = parse_variant_attrs(&variant.attrs)?;
	let raw = variant.ident.to_string();
	Ok(vattrs.rename.unwrap_or_else(|| match rename_all {
		Some(rule) => rule.apply(&raw),
		None => raw,
	}))
}

fn write_data_enum(
	variants: &Punctuated<Variant, Token![,]>,
	rename_all: Option<RenameAll>,
	tag: Option<&str>,
	title: Option<&str>,
	desc: Option<&str>,
	deprecated: Option<bool>,
	b: &mut JsonBuilder,
) -> syn::Result<()> {
	b.push_raw("{\"oneOf\":[");
	for (i, variant) in variants.iter().enumerate() {
		if i > 0 {
			b.push_raw(",");
		}
		let label = variant_label(variant, rename_all)?;
		let vdesc = extract_doc_comment(&variant.attrs);
		if let Some(tag_field) = tag {
			write_internally_tagged_variant(variant, &label, tag_field, vdesc.as_deref(), b)?;
		} else {
			write_externally_tagged_variant(variant, &label, vdesc.as_deref(), b)?;
		}
	}
	b.push_raw("]");
	if let Some(tag_field) = tag {
		b.push_raw(",\"discriminator\":{\"propertyName\":");
		b.push_json_str(tag_field);
		b.push_raw("}");
	}
	write_container_meta(b, title, desc, deprecated);
	b.push_raw("}");
	Ok(())
}

fn write_externally_tagged_variant(
	variant: &Variant,
	label: &str,
	vdesc: Option<&str>,
	b: &mut JsonBuilder,
) -> syn::Result<()> {
	match &variant.fields {
		Fields::Unit => {
			b.push_raw("{\"type\":\"string\"");
			if let Some(d) = vdesc {
				b.push_raw(",\"description\":");
				b.push_json_str(d);
			}
			b.push_raw(",\"enum\":[");
			b.push_json_str(label);
			b.push_raw("]}");
		}
		Fields::Unnamed(unnamed) => {
			b.push_raw("{\"type\":\"object\"");
			if let Some(d) = vdesc {
				b.push_raw(",\"description\":");
				b.push_json_str(d);
			}
			b.push_raw(",\"properties\":{");
			b.push_json_str(label);
			b.push_raw(":");
			write_tuple_fields_schema(unnamed, b)?;
			b.push_raw("},\"required\":[");
			b.push_json_str(label);
			b.push_raw("]}");
		}
		Fields::Named(named) => {
			b.push_raw("{\"type\":\"object\"");
			if let Some(d) = vdesc {
				b.push_raw(",\"description\":");
				b.push_json_str(d);
			}
			b.push_raw(",\"properties\":{");
			b.push_json_str(label);
			b.push_raw(":");
			write_named_fields_object(named, None, b)?;
			b.push_raw("},\"required\":[");
			b.push_json_str(label);
			b.push_raw("]}");
		}
	}
	Ok(())
}

fn write_internally_tagged_variant(
	variant: &Variant,
	label: &str,
	tag_field: &str,
	vdesc: Option<&str>,
	b: &mut JsonBuilder,
) -> syn::Result<()> {
	match &variant.fields {
		Fields::Unit => {
			b.push_raw("{\"type\":\"object\"");
			if let Some(d) = vdesc {
				b.push_raw(",\"description\":");
				b.push_json_str(d);
			}
			b.push_raw(",\"properties\":{");
			b.push_json_str(tag_field);
			b.push_raw(":{\"type\":\"string\",\"enum\":[");
			b.push_json_str(label);
			b.push_raw("]}},\"required\":[");
			b.push_json_str(tag_field);
			b.push_raw("]}");
		}
		Fields::Named(named) => {
			if let Some(d) = vdesc {
				b.push_raw("{\"description\":");
				b.push_json_str(d);
				b.push_raw(",\"allOf\":[");
				write_named_fields_object(named, Some((tag_field, label)), b)?;
				b.push_raw("]}");
			} else {
				write_named_fields_object(named, Some((tag_field, label)), b)?;
			}
		}
		Fields::Unnamed(_) => {
			return Err(syn::Error::new_spanned(
				&variant.ident,
				"internally tagged enums (`#[openapi(tag = \"...\")]`) only support unit and struct variants",
			));
		}
	}
	Ok(())
}

fn write_tuple_fields_schema(fields: &syn::FieldsUnnamed, b: &mut JsonBuilder) -> syn::Result<()> {
	if fields.unnamed.len() == 1 {
		let (inner_ty, _) = unwrap_option(&fields.unnamed[0].ty);
		return write_type_schema(inner_ty, None, &FieldAttrs::default(), b);
	}
	let len = fields.unnamed.len();
	b.push_raw(&format!(
		"{{\"type\":\"array\",\"minItems\":{len},\"maxItems\":{len},\"items\":{{\"oneOf\":["
	));
	for (i, f) in fields.unnamed.iter().enumerate() {
		if i > 0 {
			b.push_raw(",");
		}
		let (inner_ty, _) = unwrap_option(&f.ty);
		write_type_schema(inner_ty, None, &FieldAttrs::default(), b)?;
	}
	b.push_raw("]}}");
	Ok(())
}

fn write_named_fields_object(
	named: &syn::FieldsNamed,
	tag_prop: Option<(&str, &str)>,
	b: &mut JsonBuilder,
) -> syn::Result<()> {
	b.push_raw("{\"type\":\"object\",\"properties\":{");
	let mut required = Vec::new();
	let mut first = true;
	if let Some((tag_field, label)) = tag_prop {
		first = false;
		b.push_json_str(tag_field);
		b.push_raw(":{\"type\":\"string\",\"enum\":[");
		b.push_json_str(label);
		b.push_raw("]}");
		required.push(tag_field.to_owned());
	}
	for field in &named.named {
		let fattrs = parse_field_attrs(&field.attrs)?;
		if fattrs.skip {
			continue;
		}
		let Some(ref ident) = field.ident else {
			continue;
		};
		if !first {
			b.push_raw(",");
		}
		first = false;
		let prop_name = fattrs
			.rename
			.as_deref()
			.map(str::to_owned)
			.unwrap_or_else(|| ident.to_string());
		b.push_json_str(&prop_name);
		b.push_raw(":");
		let (inner_ty, is_option) = unwrap_option(&field.ty);
		let desc = fattrs
			.description
			.clone()
			.or_else(|| extract_doc_comment(&field.attrs));
		write_type_schema(inner_ty, desc.as_deref(), &fattrs, b)?;
		if fattrs.required.unwrap_or(!is_option) {
			required.push(prop_name);
		}
	}
	b.push_raw("}");
	if !required.is_empty() {
		b.push_raw(",\"required\":[");
		for (i, r) in required.iter().enumerate() {
			if i > 0 {
				b.push_raw(",");
			}
			b.push_json_str(r);
		}
		b.push_raw("]");
	}
	b.push_raw("}");
	Ok(())
}

fn unwrap_option(ty: &Type) -> (&Type, bool) {
	if let Type::Path(tp) = ty
		&& let Some(seg) = tp.path.segments.last()
		&& seg.ident == "Option"
		&& let PathArguments::AngleBracketed(ref args) = seg.arguments
		&& let Some(GenericArgument::Type(inner)) = args.args.first()
	{
		return (inner, true);
	}
	(ty, false)
}

fn write_type_schema(
	ty: &Type,
	desc: Option<&str>,
	attrs: &FieldAttrs,
	b: &mut JsonBuilder,
) -> syn::Result<()> {
	match ty {
		Type::Reference(tr) => write_type_schema(&tr.elem, desc, attrs, b),
		Type::Slice(ts) => {
			b.push_raw("{\"type\":\"array\"");
			write_common_field_attrs(desc, attrs, b);
			b.push_raw(",\"items\":");
			write_type_schema(&ts.elem, None, &FieldAttrs::default(), b)?;
			b.push_raw("}");
			Ok(())
		}
		Type::Array(ta) => {
			b.push_raw("{\"type\":\"array\"");
			write_common_field_attrs(desc, attrs, b);
			if attrs.max_items.is_none()
				&& let Expr::Lit(el) = &ta.len
				&& let Lit::Int(n) = &el.lit
				&& let Ok(val) = n.base10_parse::<u64>()
			{
				b.push_raw(&format!(",\"maxItems\":{val}"));
			}
			b.push_raw(",\"items\":");
			write_type_schema(&ta.elem, None, &FieldAttrs::default(), b)?;
			b.push_raw("}");
			Ok(())
		}
		Type::Path(tp) => {
			let Some(seg) = tp.path.segments.last() else {
				return Err(syn::Error::new_spanned(ty, "empty type path"));
			};
			let name = seg.ident.to_string();
			match name.as_str() {
				"bool" => {
					write_primitive("boolean", desc, None, attrs, b);
					Ok(())
				}
				"u8" | "u16" | "u32" | "u64" | "usize" => {
					write_primitive("integer", desc, Some("0"), attrs, b);
					Ok(())
				}
				"i8" | "i16" | "i32" | "i64" | "isize" => {
					write_primitive("integer", desc, None, attrs, b);
					Ok(())
				}
				"f32" | "f64" => {
					write_primitive("number", desc, None, attrs, b);
					Ok(())
				}
				"str" => {
					write_primitive("string", desc, None, attrs, b);
					Ok(())
				}
				"String" => {
					let mut max_len = attrs.max_length;
					if max_len.is_none()
						&& let PathArguments::AngleBracketed(ref args) = seg.arguments
						&& let Some(GenericArgument::Const(Expr::Lit(el))) = args.args.first()
						&& let Lit::Int(n) = &el.lit
					{
						max_len = n.base10_parse::<u64>().ok();
					}
					b.push_raw("{\"type\":\"string\"");
					write_common_field_attrs_with_max_len(desc, max_len, attrs, b);
					b.push_raw("}");
					Ok(())
				}
				"Vec" => {
					let (elem_ty, inferred_max) = extract_vec_args(seg, ty)?;
					b.push_raw("{\"type\":\"array\"");
					write_common_field_attrs(desc, attrs, b);
					if attrs.max_items.is_none()
						&& let Some(max) = inferred_max
					{
						b.push_raw(&format!(",\"maxItems\":{max}"));
					}
					b.push_raw(",\"items\":");
					write_type_schema(elem_ty, None, &FieldAttrs::default(), b)?;
					b.push_raw("}");
					Ok(())
				}
				_ => {
					let path = &tp.path;
					if desc.is_some()
						|| attrs.nullable.is_some()
						|| attrs.default.is_some()
						|| attrs.read_only.is_some()
						|| attrs.write_only.is_some()
						|| attrs.deprecated.is_some()
						|| attrs.title.is_some()
						|| attrs.additional_properties.is_some()
					{
						b.push_raw("{");
						let mut first = true;
						if let Some(t) = attrs.title.as_deref() {
							first = false;
							b.push_raw("\"title\":");
							b.push_json_str(t);
						}
						if let Some(d) = desc {
							if !first {
								b.push_raw(",");
							}
							first = false;
							b.push_raw("\"description\":");
							b.push_json_str(d);
						}
						if let Some(n) = attrs.nullable {
							if !first {
								b.push_raw(",");
							}
							first = false;
							b.push_raw(if n {
								"\"nullable\":true"
							} else {
								"\"nullable\":false"
							});
						}
						if let Some(ro) = attrs.read_only {
							if !first {
								b.push_raw(",");
							}
							first = false;
							b.push_raw(if ro {
								"\"readOnly\":true"
							} else {
								"\"readOnly\":false"
							});
						}
						if let Some(wo) = attrs.write_only {
							if !first {
								b.push_raw(",");
							}
							first = false;
							b.push_raw(if wo {
								"\"writeOnly\":true"
							} else {
								"\"writeOnly\":false"
							});
						}
						if let Some(dep) = attrs.deprecated {
							if !first {
								b.push_raw(",");
							}
							first = false;
							b.push_raw(if dep {
								"\"deprecated\":true"
							} else {
								"\"deprecated\":false"
							});
						}
						if let Some(ref def) = attrs.default {
							if !first {
								b.push_raw(",");
							}
							first = false;
							b.push_raw("\"default\":");
							def.write_into(b);
						}
						if !first {
							b.push_raw(",");
						}
						b.push_raw("\"allOf\":[{\"$ref\":\"#/components/schemas/");
						b.push_expr(quote! {
							<#path as ::sdk_firmware::net::http::openapi::OpenApiSchema>::SCHEMA_NAME
						});
						b.push_raw("\"}]}");
					} else {
						b.push_raw("{\"$ref\":\"#/components/schemas/");
						b.push_expr(quote! {
							<#path as ::sdk_firmware::net::http::openapi::OpenApiSchema>::SCHEMA_NAME
						});
						b.push_raw("\"}");
					}
					Ok(())
				}
			}
		}
		_ => Err(syn::Error::new_spanned(
			ty,
			"unsupported field type for #[derive(OpenApiSchema)]",
		)),
	}
}

fn write_primitive(
	json_type: &str,
	desc: Option<&str>,
	default_min: Option<&str>,
	attrs: &FieldAttrs,
	b: &mut JsonBuilder,
) {
	b.push_raw("{\"type\":");
	b.push_json_str(json_type);
	if let Some(t) = attrs.title.as_deref() {
		b.push_raw(",\"title\":");
		b.push_json_str(t);
	}
	if let Some(d) = desc {
		b.push_raw(",\"description\":");
		b.push_json_str(d);
	}
	if let Some(ref fmt) = attrs.format {
		b.push_raw(",\"format\":");
		b.push_json_str(fmt);
	}
	if let Some(n) = attrs.nullable {
		b.push_raw(if n {
			",\"nullable\":true"
		} else {
			",\"nullable\":false"
		});
	}
	if let Some(ro) = attrs.read_only {
		b.push_raw(if ro {
			",\"readOnly\":true"
		} else {
			",\"readOnly\":false"
		});
	}
	if let Some(wo) = attrs.write_only {
		b.push_raw(if wo {
			",\"writeOnly\":true"
		} else {
			",\"writeOnly\":false"
		});
	}
	if let Some(dep) = attrs.deprecated {
		b.push_raw(if dep {
			",\"deprecated\":true"
		} else {
			",\"deprecated\":false"
		});
	}
	if let Some(min) = attrs.min.as_deref().or(default_min) {
		b.push_raw(",\"minimum\":");
		b.push_raw(min);
	}
	if let Some(ref max) = attrs.max {
		b.push_raw(",\"maximum\":");
		b.push_raw(max);
	}
	if let Some(ex_min) = attrs.exclusive_min {
		b.push_raw(if ex_min {
			",\"exclusiveMinimum\":true"
		} else {
			",\"exclusiveMinimum\":false"
		});
	}
	if let Some(ex_max) = attrs.exclusive_max {
		b.push_raw(if ex_max {
			",\"exclusiveMaximum\":true"
		} else {
			",\"exclusiveMaximum\":false"
		});
	}
	if let Some(ref mult) = attrs.multiple_of {
		b.push_raw(",\"multipleOf\":");
		b.push_raw(mult);
	}
	if let Some(ml) = attrs.min_length {
		b.push_raw(&format!(",\"minLength\":{ml}"));
	}
	if let Some(xl) = attrs.max_length {
		b.push_raw(&format!(",\"maxLength\":{xl}"));
	}
	if let Some(ref pat) = attrs.pattern {
		b.push_raw(",\"pattern\":");
		b.push_json_str(pat);
	}
	if let Some(ref def) = attrs.default {
		b.push_raw(",\"default\":");
		def.write_into(b);
	}
	if let Some(ref ex) = attrs.example {
		b.push_raw(",\"example\":");
		ex.write_into(b);
	}
	b.push_raw("}");
}

fn write_common_field_attrs(desc: Option<&str>, attrs: &FieldAttrs, b: &mut JsonBuilder) {
	write_common_field_attrs_with_max_len(desc, attrs.max_length, attrs, b);
}

fn write_common_field_attrs_with_max_len(
	desc: Option<&str>,
	max_len: Option<u64>,
	attrs: &FieldAttrs,
	b: &mut JsonBuilder,
) {
	if let Some(t) = attrs.title.as_deref() {
		b.push_raw(",\"title\":");
		b.push_json_str(t);
	}
	if let Some(d) = desc {
		b.push_raw(",\"description\":");
		b.push_json_str(d);
	}
	if let Some(ref fmt) = attrs.format {
		b.push_raw(",\"format\":");
		b.push_json_str(fmt);
	}
	if let Some(n) = attrs.nullable {
		b.push_raw(if n {
			",\"nullable\":true"
		} else {
			",\"nullable\":false"
		});
	}
	if let Some(ro) = attrs.read_only {
		b.push_raw(if ro {
			",\"readOnly\":true"
		} else {
			",\"readOnly\":false"
		});
	}
	if let Some(wo) = attrs.write_only {
		b.push_raw(if wo {
			",\"writeOnly\":true"
		} else {
			",\"writeOnly\":false"
		});
	}
	if let Some(dep) = attrs.deprecated {
		b.push_raw(if dep {
			",\"deprecated\":true"
		} else {
			",\"deprecated\":false"
		});
	}
	if let Some(ml) = attrs.min_length {
		b.push_raw(&format!(",\"minLength\":{ml}"));
	}
	if let Some(xl) = max_len {
		b.push_raw(&format!(",\"maxLength\":{xl}"));
	}
	if let Some(ref pat) = attrs.pattern {
		b.push_raw(",\"pattern\":");
		b.push_json_str(pat);
	}
	if let Some(mi) = attrs.min_items {
		b.push_raw(&format!(",\"minItems\":{mi}"));
	}
	if let Some(xi) = attrs.max_items {
		b.push_raw(&format!(",\"maxItems\":{xi}"));
	}
	if let Some(ui) = attrs.unique_items {
		b.push_raw(if ui {
			",\"uniqueItems\":true"
		} else {
			",\"uniqueItems\":false"
		});
	}
	if let Some(ref def) = attrs.default {
		b.push_raw(",\"default\":");
		def.write_into(b);
	}
	if let Some(ref ex) = attrs.example {
		b.push_raw(",\"example\":");
		ex.write_into(b);
	}
}

fn extract_vec_args<'a>(
	seg: &'a syn::PathSegment,
	ty: &Type,
) -> syn::Result<(&'a Type, Option<u64>)> {
	let PathArguments::AngleBracketed(ref args) = seg.arguments else {
		return Err(syn::Error::new_spanned(
			ty,
			"expected Vec<T, N> type arguments",
		));
	};
	let mut elem_ty = None;
	let mut max_items = None;
	for arg in &args.args {
		match arg {
			GenericArgument::Type(t) if elem_ty.is_none() => elem_ty = Some(t),
			GenericArgument::Const(Expr::Lit(el)) => {
				if let Lit::Int(n) = &el.lit {
					max_items = n.base10_parse::<u64>().ok();
				}
			}
			_ => {}
		}
	}
	let elem_ty =
		elem_ty.ok_or_else(|| syn::Error::new_spanned(ty, "Vec requires an element type"))?;
	Ok((elem_ty, max_items))
}

fn extract_doc_comment(attrs: &[Attribute]) -> Option<String> {
	let mut lines = Vec::new();
	for attr in attrs {
		if !attr.path().is_ident("doc") {
			continue;
		}
		if let Meta::NameValue(nv) = &attr.meta
			&& let Expr::Lit(el) = &nv.value
			&& let Lit::Str(s) = &el.lit
		{
			let trimmed = s.value().trim().to_owned();
			if !trimmed.is_empty() {
				lines.push(trimmed);
			}
		}
	}
	if lines.is_empty() {
		None
	} else {
		Some(lines.join(" "))
	}
}

fn parse_container_attrs(attrs: &[Attribute]) -> syn::Result<ContainerAttrs> {
	let mut out = ContainerAttrs::default();
	for attr in attrs {
		if !attr.path().is_ident("openapi") {
			continue;
		}
		let metas: Punctuated<Meta, Token![,]> =
			attr.parse_args_with(Punctuated::parse_terminated)?;
		for meta in metas {
			match meta {
				Meta::NameValue(nv) if nv.path.is_ident("rename") => {
					out.rename = Some(expect_str_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("rename_all") => {
					let val = expect_str_expr(&nv.value)?;
					out.rename_all =
						Some(RenameAll::parse(&val, nv.path.segments[0].ident.span())?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("title") => {
					out.title = Some(expect_str_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("description") => {
					out.description = Some(expect_str_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("deprecated") => {
					out.deprecated = Some(expect_bool_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("tag") => {
					out.tag = Some(expect_str_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("additional_properties") => {
					out.additional_properties = Some(expect_bool_expr(&nv.value)?);
				}
				other => {
					return Err(syn::Error::new_spanned(
						other,
						"unsupported container #[openapi(...)] attribute",
					));
				}
			}
		}
	}
	Ok(out)
}

fn parse_field_attrs(attrs: &[Attribute]) -> syn::Result<FieldAttrs> {
	let mut out = FieldAttrs::default();
	for attr in attrs {
		if !attr.path().is_ident("openapi") {
			continue;
		}
		let metas: Punctuated<Meta, Token![,]> =
			attr.parse_args_with(Punctuated::parse_terminated)?;
		for meta in metas {
			match meta {
				Meta::Path(p) if p.is_ident("skip") => out.skip = true,
				Meta::NameValue(nv) if nv.path.is_ident("rename") => {
					out.rename = Some(expect_str_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("title") => {
					out.title = Some(expect_str_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("description") => {
					out.description = Some(expect_str_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("format") => {
					out.format = Some(expect_str_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("pattern") => {
					out.pattern = Some(expect_str_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("example") => {
					out.example = Some(JsonValueLit::from_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("default") => {
					out.default = Some(JsonValueLit::from_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("nullable") => {
					out.nullable = Some(expect_bool_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("read_only") => {
					out.read_only = Some(expect_bool_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("write_only") => {
					out.write_only = Some(expect_bool_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("deprecated") => {
					out.deprecated = Some(expect_bool_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("min") => {
					out.min = Some(expect_number_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("max") => {
					out.max = Some(expect_number_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("exclusive_min") => {
					out.exclusive_min = Some(expect_bool_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("exclusive_max") => {
					out.exclusive_max = Some(expect_bool_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("multiple_of") => {
					out.multiple_of = Some(expect_number_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("min_length") => {
					out.min_length = Some(expect_u64_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("max_length") => {
					out.max_length = Some(expect_u64_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("min_items") => {
					out.min_items = Some(expect_u64_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("max_items") => {
					out.max_items = Some(expect_u64_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("unique_items") => {
					out.unique_items = Some(expect_bool_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("additional_properties") => {
					out.additional_properties = Some(expect_bool_expr(&nv.value)?);
				}
				Meta::NameValue(nv) if nv.path.is_ident("required") => {
					out.required = Some(expect_bool_expr(&nv.value)?);
				}
				other => {
					return Err(syn::Error::new_spanned(
						other,
						"unsupported field #[openapi(...)] attribute",
					));
				}
			}
		}
	}
	Ok(out)
}

fn parse_variant_attrs(attrs: &[Attribute]) -> syn::Result<VariantAttrs> {
	let mut out = VariantAttrs::default();
	for attr in attrs {
		if !attr.path().is_ident("openapi") {
			continue;
		}
		let metas = Punctuated::<Meta, Token![,]>::parse_terminated
			.parse2(attr.meta.require_list()?.tokens.clone())?;
		for meta in metas {
			match meta {
				Meta::NameValue(nv) if nv.path.is_ident("rename") => {
					out.rename = Some(expect_str_expr(&nv.value)?);
				}
				other => {
					return Err(syn::Error::new_spanned(
						other,
						"unsupported variant #[openapi(...)] attribute",
					));
				}
			}
		}
	}
	Ok(out)
}

fn expect_str_expr(expr: &Expr) -> syn::Result<String> {
	if let Expr::Lit(el) = expr
		&& let Lit::Str(s) = &el.lit
	{
		return Ok(s.value());
	}
	Err(syn::Error::new_spanned(expr, "expected string literal"))
}

fn expect_bool_expr(expr: &Expr) -> syn::Result<bool> {
	if let Expr::Lit(el) = expr
		&& let Lit::Bool(b) = &el.lit
	{
		return Ok(b.value);
	}
	Err(syn::Error::new_spanned(expr, "expected boolean literal"))
}

fn expect_u64_expr(expr: &Expr) -> syn::Result<u64> {
	if let Expr::Lit(el) = expr
		&& let Lit::Int(i) = &el.lit
	{
		return i.base10_parse::<u64>();
	}
	Err(syn::Error::new_spanned(
		expr,
		"expected non-negative integer literal",
	))
}

fn expect_number_expr(expr: &Expr) -> syn::Result<String> {
	match expr {
		Expr::Lit(el) => match &el.lit {
			Lit::Int(i) => Ok(i.base10_digits().to_owned()),
			Lit::Float(f) => Ok(f.base10_digits().to_owned()),
			_ => Err(syn::Error::new_spanned(expr, "expected numeric literal")),
		},
		Expr::Unary(u) if matches!(u.op, syn::UnOp::Neg(_)) => match u.expr.as_ref() {
			Expr::Lit(el) => match &el.lit {
				Lit::Int(i) => Ok(format!("-{}", i.base10_digits())),
				Lit::Float(f) => Ok(format!("-{}", f.base10_digits())),
				_ => Err(syn::Error::new_spanned(expr, "expected numeric literal")),
			},
			_ => Err(syn::Error::new_spanned(expr, "expected numeric literal")),
		},
		_ => Err(syn::Error::new_spanned(expr, "expected numeric literal")),
	}
}

fn to_snake_case(input: &str) -> String {
	let mut out = String::with_capacity(input.len() + 4);
	for (i, ch) in input.chars().enumerate() {
		if ch.is_ascii_uppercase() {
			if i > 0 {
				out.push('_');
			}
			out.push(ch.to_ascii_lowercase());
		} else {
			out.push(ch);
		}
	}
	out
}

fn to_camel_case(input: &str) -> String {
	let mut out = String::with_capacity(input.len());
	let mut upper_next = false;
	for (i, ch) in input.chars().enumerate() {
		if ch == '_' {
			upper_next = true;
		} else if i == 0 {
			out.push(ch.to_ascii_lowercase());
			upper_next = false;
		} else if upper_next {
			out.push(ch.to_ascii_uppercase());
			upper_next = false;
		} else {
			out.push(ch);
		}
	}
	out
}
