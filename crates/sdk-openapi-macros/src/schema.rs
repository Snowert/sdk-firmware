//! Complete OpenAPI 3.0.3 Schema Object AST, parser, `$ref` collector, and
//! static JSON emitter.

use std::collections::BTreeMap;

use proc_macro2::Span;
use quote::{ToTokens, quote};
use syn::ext::IdentExt as _;
use syn::parse::{Parse, ParseStream};
use syn::{Ident, LitBool, LitInt, LitStr, Path, Token, braced, bracketed, parenthesized};

use crate::json::{Extensions, JsonBuilder, JsonValueLit, parse_number_raw};

/// Tracks both Rust `OpenApiSchema` type references and raw named
/// `#/components/schemas/<Name>` references for compile-time validation.
#[derive(Default)]
pub struct SchemaRefs {
	pub rust_types: BTreeMap<String, Path>,
	pub raw_names: Vec<(Span, String)>,
}

/// Converts a Rust `Path` into a whitespace-stripped deduplication key.
pub fn canonical_path_key(path: &Path) -> String {
	path.to_token_stream()
		.to_string()
		.chars()
		.filter(|c| !c.is_whitespace())
		.collect()
}

/// `additionalProperties` value for an object schema.
pub enum AdditionalProps {
	Bool(bool),
	Schema(Box<SchemaExpr>),
}

impl AdditionalProps {
	pub fn parse_value(input: ParseStream<'_>) -> syn::Result<Self> {
		if input.peek(LitBool) {
			Ok(Self::Bool(input.parse::<LitBool>()?.value()))
		} else {
			Ok(Self::Schema(Box::new(SchemaExpr::parse(input)?)))
		}
	}

	pub fn collect_refs(&self, refs: &mut SchemaRefs) {
		if let Self::Schema(s) = self {
			s.collect_refs(refs);
		}
	}

	pub fn write_into(&self, b: &mut JsonBuilder) {
		match self {
			Self::Bool(v) => b.push_raw(if *v { "true" } else { "false" }),
			Self::Schema(s) => s.write_into(b),
		}
	}
}

/// Constraints attached to primitive, array, or object OpenAPI 3.0.3 schemas.
#[derive(Default)]
pub struct SchemaConstraints {
	pub title: Option<LitStr>,
	pub description: Option<LitStr>,
	pub format: Option<LitStr>,
	pub example: Option<JsonValueLit>,
	pub default: Option<JsonValueLit>,
	pub nullable: Option<bool>,
	pub read_only: Option<bool>,
	pub write_only: Option<bool>,
	pub deprecated: Option<bool>,
	pub min: Option<String>,
	pub max: Option<String>,
	pub exclusive_min: Option<bool>,
	pub exclusive_max: Option<bool>,
	pub multiple_of: Option<String>,
	pub min_length: Option<u64>,
	pub max_length: Option<u64>,
	pub pattern: Option<LitStr>,
	pub min_items: Option<u64>,
	pub max_items: Option<u64>,
	pub unique_items: Option<bool>,
	pub min_properties: Option<u64>,
	pub max_properties: Option<u64>,
	pub enum_values: Vec<JsonValueLit>,
	pub extensions: Extensions,
}

impl SchemaConstraints {
	/// Parses a single `key: value` constraint entry if recognized.
	pub fn parse_field(&mut self, key: &Ident, input: ParseStream<'_>) -> syn::Result<bool> {
		match key.to_string().as_str() {
			"title" => self.title = Some(input.parse::<LitStr>()?),
			"description" => self.description = Some(input.parse::<LitStr>()?),
			"format" => self.format = Some(input.parse::<LitStr>()?),
			"example" => self.example = Some(JsonValueLit::parse(input)?),
			"default" => self.default = Some(JsonValueLit::parse(input)?),
			"nullable" => self.nullable = Some(input.parse::<LitBool>()?.value()),
			"read_only" => self.read_only = Some(input.parse::<LitBool>()?.value()),
			"write_only" => self.write_only = Some(input.parse::<LitBool>()?.value()),
			"deprecated" => self.deprecated = Some(input.parse::<LitBool>()?.value()),
			"min" => self.min = Some(parse_number_raw(input)?),
			"max" => self.max = Some(parse_number_raw(input)?),
			"exclusive_min" => self.exclusive_min = Some(input.parse::<LitBool>()?.value()),
			"exclusive_max" => self.exclusive_max = Some(input.parse::<LitBool>()?.value()),
			"multiple_of" => self.multiple_of = Some(parse_number_raw(input)?),
			"min_length" => self.min_length = Some(input.parse::<LitInt>()?.base10_parse()?),
			"max_length" => self.max_length = Some(input.parse::<LitInt>()?.base10_parse()?),
			"pattern" => self.pattern = Some(input.parse::<LitStr>()?),
			"min_items" => self.min_items = Some(input.parse::<LitInt>()?.base10_parse()?),
			"max_items" => self.max_items = Some(input.parse::<LitInt>()?.base10_parse()?),
			"unique_items" => self.unique_items = Some(input.parse::<LitBool>()?.value()),
			"min_properties" => {
				self.min_properties = Some(input.parse::<LitInt>()?.base10_parse()?)
			}
			"max_properties" => {
				self.max_properties = Some(input.parse::<LitInt>()?.base10_parse()?)
			}
			"enum" => {
				let list;
				bracketed!(list in input);
				while !list.is_empty() {
					self.enum_values.push(JsonValueLit::parse(&list)?);
					if list.peek(Token![,]) {
						list.parse::<Token![,]>()?;
					} else {
						break;
					}
				}
			}
			"extensions" => self.extensions = Extensions::parse_braced(input)?,
			_ => return Ok(false),
		}
		Ok(true)
	}

	pub fn parse_paren(input: ParseStream<'_>) -> syn::Result<Self> {
		let mut c = Self::default();
		while !input.is_empty() {
			let key: Ident = Ident::parse_any(input)?;
			input.parse::<Token![:]>()?;
			if !c.parse_field(&key, input)? {
				return Err(syn::Error::new(
					key.span(),
					format!("unknown schema constraint `{key}`"),
				));
			}
			if input.peek(Token![,]) {
				input.parse::<Token![,]>()?;
			} else {
				break;
			}
		}
		Ok(c)
	}

	pub fn write_into(&self, b: &mut JsonBuilder) {
		if let Some(ref title) = self.title {
			b.push_raw(",\"title\":");
			b.push_json_str(&title.value());
		}
		if let Some(ref desc) = self.description {
			b.push_raw(",\"description\":");
			b.push_json_str(&desc.value());
		}
		if let Some(ref fmt) = self.format {
			b.push_raw(",\"format\":");
			b.push_json_str(&fmt.value());
		}
		if let Some(nullable) = self.nullable {
			b.push_raw(if nullable {
				",\"nullable\":true"
			} else {
				",\"nullable\":false"
			});
		}
		if let Some(ro) = self.read_only {
			b.push_raw(if ro {
				",\"readOnly\":true"
			} else {
				",\"readOnly\":false"
			});
		}
		if let Some(wo) = self.write_only {
			b.push_raw(if wo {
				",\"writeOnly\":true"
			} else {
				",\"writeOnly\":false"
			});
		}
		if let Some(dep) = self.deprecated {
			b.push_raw(if dep {
				",\"deprecated\":true"
			} else {
				",\"deprecated\":false"
			});
		}
		if let Some(ref min) = self.min {
			b.push_raw(",\"minimum\":");
			b.push_raw(min);
		}
		if let Some(ref max) = self.max {
			b.push_raw(",\"maximum\":");
			b.push_raw(max);
		}
		if let Some(ex_min) = self.exclusive_min {
			b.push_raw(if ex_min {
				",\"exclusiveMinimum\":true"
			} else {
				",\"exclusiveMinimum\":false"
			});
		}
		if let Some(ex_max) = self.exclusive_max {
			b.push_raw(if ex_max {
				",\"exclusiveMaximum\":true"
			} else {
				",\"exclusiveMaximum\":false"
			});
		}
		if let Some(ref mult) = self.multiple_of {
			b.push_raw(",\"multipleOf\":");
			b.push_raw(mult);
		}
		if let Some(min_len) = self.min_length {
			b.push_raw(&format!(",\"minLength\":{min_len}"));
		}
		if let Some(max_len) = self.max_length {
			b.push_raw(&format!(",\"maxLength\":{max_len}"));
		}
		if let Some(ref pat) = self.pattern {
			b.push_raw(",\"pattern\":");
			b.push_json_str(&pat.value());
		}
		if let Some(min_items) = self.min_items {
			b.push_raw(&format!(",\"minItems\":{min_items}"));
		}
		if let Some(max_items) = self.max_items {
			b.push_raw(&format!(",\"maxItems\":{max_items}"));
		}
		if let Some(unique) = self.unique_items {
			b.push_raw(if unique {
				",\"uniqueItems\":true"
			} else {
				",\"uniqueItems\":false"
			});
		}
		if let Some(min_props) = self.min_properties {
			b.push_raw(&format!(",\"minProperties\":{min_props}"));
		}
		if let Some(max_props) = self.max_properties {
			b.push_raw(&format!(",\"maxProperties\":{max_props}"));
		}
		if !self.enum_values.is_empty() {
			b.push_raw(",\"enum\":[");
			for (i, v) in self.enum_values.iter().enumerate() {
				if i > 0 {
					b.push_raw(",");
				}
				v.write_into(b);
			}
			b.push_raw("]");
		}
		if let Some(ref def) = self.default {
			b.push_raw(",\"default\":");
			def.write_into(b);
		}
		if let Some(ref ex) = self.example {
			b.push_raw(",\"example\":");
			ex.write_into(b);
		}
		self.extensions.write_fields_into(b);
	}
}

/// Property inside an inline object schema `{ "name": Schema [required] ["desc"] }`.
pub struct ObjectProp {
	pub name: LitStr,
	pub schema: SchemaExpr,
	pub required: bool,
	pub description: Option<LitStr>,
}

/// OpenAPI 3.0.3 Discriminator Object for polymorphism (`oneOf`/`anyOf`/`allOf`).
pub struct DiscriminatorSpec {
	pub property_name: LitStr,
	pub mapping: Vec<(LitStr, SchemaRefTarget)>,
}

/// Target of a discriminator mapping entry (either a raw schema name string or
/// a Rust `OpenApiSchema` type path).
pub enum SchemaRefTarget {
	Raw(LitStr),
	Type(Path),
}

impl DiscriminatorSpec {
	fn parse_paren(input: ParseStream<'_>) -> syn::Result<Self> {
		let property_name: LitStr = input.parse()?;
		let mut mapping = Vec::new();
		if input.peek(Token![,]) {
			input.parse::<Token![,]>()?;
			if !input.is_empty() {
				let map_content;
				braced!(map_content in input);
				while !map_content.is_empty() {
					let key: LitStr = map_content.parse()?;
					map_content.parse::<Token![=>]>()?;
					let target = if map_content.peek(LitStr) {
						SchemaRefTarget::Raw(map_content.parse::<LitStr>()?)
					} else {
						let path: Path = map_content.parse()?;
						if path.is_ident("ref_schema") && map_content.peek(syn::token::Paren) {
							let paren;
							parenthesized!(paren in map_content);
							let name: LitStr = paren.parse()?;
							let _ = paren.parse::<Option<Token![,]>>()?;
							SchemaRefTarget::Raw(name)
						} else {
							SchemaRefTarget::Type(path)
						}
					};
					mapping.push((key, target));
					if map_content.peek(Token![,]) {
						map_content.parse::<Token![,]>()?;
					} else {
						break;
					}
				}
				let _ = input.parse::<Option<Token![,]>>()?;
			}
		}
		Ok(Self {
			property_name,
			mapping,
		})
	}

	fn collect_refs(&self, refs: &mut SchemaRefs) {
		for (_, target) in &self.mapping {
			match target {
				SchemaRefTarget::Raw(name) => refs.raw_names.push((name.span(), name.value())),
				SchemaRefTarget::Type(path) => {
					let key = canonical_path_key(path);
					refs.rust_types.entry(key).or_insert_with(|| path.clone());
				}
			}
		}
	}

	fn write_into(&self, b: &mut JsonBuilder) {
		b.push_raw("{\"propertyName\":");
		b.push_json_str(&self.property_name.value());
		if !self.mapping.is_empty() {
			b.push_raw(",\"mapping\":{");
			for (i, (k, target)) in self.mapping.iter().enumerate() {
				if i > 0 {
					b.push_raw(",");
				}
				b.push_json_str(&k.value());
				b.push_raw(":\"#/components/schemas/");
				match target {
					SchemaRefTarget::Raw(name) => {
						b.push_raw(&crate::json::escape_json_str(&name.value()));
					}
					SchemaRefTarget::Type(path) => {
						b.push_expr(quote! {
							<#path as ::sdk_firmware::net::http::openapi::OpenApiSchema>::SCHEMA_NAME
						});
					}
				}
				b.push_raw("\"");
			}
			b.push_raw("}");
		}
		b.push_raw("}");
	}
}

/// Composition keyword (`oneOf`, `anyOf`, `allOf`).
#[derive(Clone, Copy)]
pub enum Combinator {
	OneOf,
	AnyOf,
	AllOf,
}

impl Combinator {
	fn as_str(self) -> &'static str {
		match self {
			Self::OneOf => "oneOf",
			Self::AnyOf => "anyOf",
			Self::AllOf => "allOf",
		}
	}
}

/// Complete OpenAPI 3.0.3 schema expression.
pub enum SchemaExpr {
	Primitive {
		json_type: &'static str,
		constraints: SchemaConstraints,
	},
	Array {
		items: Box<SchemaExpr>,
		constraints: SchemaConstraints,
	},
	Object {
		props: Vec<ObjectProp>,
		additional_properties: Option<AdditionalProps>,
		constraints: SchemaConstraints,
	},
	Map {
		value: Box<SchemaExpr>,
		constraints: SchemaConstraints,
	},
	Combined {
		kind: Combinator,
		schemas: Vec<SchemaExpr>,
		discriminator: Option<DiscriminatorSpec>,
		constraints: SchemaConstraints,
	},
	Not {
		schema: Box<SchemaExpr>,
		constraints: SchemaConstraints,
	},
	RawRef(LitStr),
	Ref(Path),
}

impl Parse for SchemaExpr {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		if input.peek(syn::token::Bracket) {
			let inner;
			bracketed!(inner in input);
			let elem = SchemaExpr::parse(&inner)?;
			let _ = inner.parse::<Option<Token![,]>>()?;
			return Ok(Self::Array {
				items: Box::new(elem),
				constraints: SchemaConstraints::default(),
			});
		}
		if input.peek(syn::token::Brace) {
			let (props, additional_properties) = parse_object_fields(input)?;
			return Ok(Self::Object {
				props,
				additional_properties,
				constraints: SchemaConstraints::default(),
			});
		}

		let path: Path = input.parse()?;
		if let Some(ident) = path.get_ident() {
			match ident.to_string().as_str() {
				"string" | "integer" | "number" | "boolean" => {
					let json_type = match ident.to_string().as_str() {
						"string" => "string",
						"integer" => "integer",
						"number" => "number",
						_ => "boolean",
					};
					let constraints = if input.peek(syn::token::Paren) {
						let inner;
						parenthesized!(inner in input);
						SchemaConstraints::parse_paren(&inner)?
					} else {
						SchemaConstraints::default()
					};
					return Ok(Self::Primitive {
						json_type,
						constraints,
					});
				}
				"array" if input.peek(syn::token::Paren) => {
					let inner;
					parenthesized!(inner in input);
					let items = SchemaExpr::parse(&inner)?;
					let mut constraints = SchemaConstraints::default();
					while inner.peek(Token![,]) {
						inner.parse::<Token![,]>()?;
						if inner.is_empty() {
							break;
						}
						let key: Ident = Ident::parse_any(&inner)?;
						inner.parse::<Token![:]>()?;
						if !constraints.parse_field(&key, &inner)? {
							return Err(syn::Error::new(
								key.span(),
								format!("unknown array schema field `{key}`"),
							));
						}
					}
					return Ok(Self::Array {
						items: Box::new(items),
						constraints,
					});
				}
				"map" if input.peek(syn::token::Paren) => {
					let inner;
					parenthesized!(inner in input);
					let value = SchemaExpr::parse(&inner)?;
					let mut constraints = SchemaConstraints::default();
					while inner.peek(Token![,]) {
						inner.parse::<Token![,]>()?;
						if inner.is_empty() {
							break;
						}
						let key: Ident = Ident::parse_any(&inner)?;
						inner.parse::<Token![:]>()?;
						if !constraints.parse_field(&key, &inner)? {
							return Err(syn::Error::new(
								key.span(),
								format!("unknown map schema field `{key}`"),
							));
						}
					}
					return Ok(Self::Map {
						value: Box::new(value),
						constraints,
					});
				}
				"object" if input.peek(syn::token::Paren) => {
					let inner;
					parenthesized!(inner in input);
					let (props, mut additional_properties) = parse_object_fields(&inner)?;
					let mut constraints = SchemaConstraints::default();
					while inner.peek(Token![,]) {
						inner.parse::<Token![,]>()?;
						if inner.is_empty() {
							break;
						}
						let key: Ident = Ident::parse_any(&inner)?;
						inner.parse::<Token![:]>()?;
						if key == "additional_properties" {
							additional_properties = Some(AdditionalProps::parse_value(&inner)?);
						} else if !constraints.parse_field(&key, &inner)? {
							return Err(syn::Error::new(
								key.span(),
								format!("unknown object schema field `{key}`"),
							));
						}
					}
					return Ok(Self::Object {
						props,
						additional_properties,
						constraints,
					});
				}
				kw @ ("one_of" | "any_of" | "all_of") if input.peek(syn::token::Paren) => {
					let kind = match kw {
						"one_of" => Combinator::OneOf,
						"any_of" => Combinator::AnyOf,
						_ => Combinator::AllOf,
					};
					let inner;
					parenthesized!(inner in input);
					let list_content;
					bracketed!(list_content in inner);
					let mut schemas = Vec::new();
					while !list_content.is_empty() {
						schemas.push(SchemaExpr::parse(&list_content)?);
						if list_content.peek(Token![,]) {
							list_content.parse::<Token![,]>()?;
						} else {
							break;
						}
					}
					if schemas.is_empty() {
						return Err(syn::Error::new(
							ident.span(),
							format!("`{kw}` requires at least one subschema"),
						));
					}
					let mut discriminator = None;
					let mut constraints = SchemaConstraints::default();
					while inner.peek(Token![,]) {
						inner.parse::<Token![,]>()?;
						if inner.is_empty() {
							break;
						}
						let key: Ident = Ident::parse_any(&inner)?;
						inner.parse::<Token![:]>()?;
						if key == "discriminator" {
							let disc_content;
							parenthesized!(disc_content in inner);
							discriminator = Some(DiscriminatorSpec::parse_paren(&disc_content)?);
						} else if !constraints.parse_field(&key, &inner)? {
							return Err(syn::Error::new(
								key.span(),
								format!("unknown `{kw}` field `{key}`"),
							));
						}
					}
					return Ok(Self::Combined {
						kind,
						schemas,
						discriminator,
						constraints,
					});
				}
				"not" if input.peek(syn::token::Paren) => {
					let inner;
					parenthesized!(inner in input);
					let schema = SchemaExpr::parse(&inner)?;
					let mut constraints = SchemaConstraints::default();
					while inner.peek(Token![,]) {
						inner.parse::<Token![,]>()?;
						if inner.is_empty() {
							break;
						}
						let key: Ident = Ident::parse_any(&inner)?;
						inner.parse::<Token![:]>()?;
						if !constraints.parse_field(&key, &inner)? {
							return Err(syn::Error::new(
								key.span(),
								format!("unknown `not` schema field `{key}`"),
							));
						}
					}
					return Ok(Self::Not {
						schema: Box::new(schema),
						constraints,
					});
				}
				"ref_schema" if input.peek(syn::token::Paren) => {
					let inner;
					parenthesized!(inner in input);
					let name: LitStr = inner.parse()?;
					let _ = inner.parse::<Option<Token![,]>>()?;
					return Ok(Self::RawRef(name));
				}
				_ => {}
			}
		}
		Ok(Self::Ref(path))
	}
}

fn parse_object_fields(
	input: ParseStream<'_>,
) -> syn::Result<(Vec<ObjectProp>, Option<AdditionalProps>)> {
	let inner;
	braced!(inner in input);
	let mut props = Vec::new();
	let mut additional_properties = None;
	while !inner.is_empty() {
		if inner.peek(Ident) {
			let kw: Ident = inner.parse()?;
			if kw == "additional_properties" {
				inner.parse::<Token![:]>()?;
				additional_properties = Some(AdditionalProps::parse_value(&inner)?);
				if inner.peek(Token![,]) {
					inner.parse::<Token![,]>()?;
					continue;
				}
				break;
			}
			return Err(syn::Error::new(
				kw.span(),
				format!("expected property name string or `additional_properties`, got `{kw}`"),
			));
		}
		let name: LitStr = inner.parse()?;
		inner.parse::<Token![:]>()?;
		let schema = SchemaExpr::parse(&inner)?;
		let mut required = false;
		if inner.peek(Ident) {
			let kw: Ident = inner.parse()?;
			if kw == "required" {
				required = true;
			} else {
				return Err(syn::Error::new(
					kw.span(),
					format!("expected `required` or description string, got `{kw}`"),
				));
			}
		}
		let description = if inner.peek(LitStr) {
			Some(inner.parse::<LitStr>()?)
		} else {
			None
		};
		props.push(ObjectProp {
			name,
			schema,
			required,
			description,
		});
		if inner.peek(Token![,]) {
			inner.parse::<Token![,]>()?;
		} else {
			break;
		}
	}
	Ok((props, additional_properties))
}

impl SchemaExpr {
	pub fn collect_refs(&self, refs: &mut SchemaRefs) {
		match self {
			Self::Primitive { .. } => {}
			Self::Array { items, .. } => items.collect_refs(refs),
			Self::Map { value, .. } => value.collect_refs(refs),
			Self::Object {
				props,
				additional_properties,
				..
			} => {
				for p in props {
					p.schema.collect_refs(refs);
				}
				if let Some(ap) = additional_properties {
					ap.collect_refs(refs);
				}
			}
			Self::Combined {
				schemas,
				discriminator,
				..
			} => {
				for s in schemas {
					s.collect_refs(refs);
				}
				if let Some(d) = discriminator {
					d.collect_refs(refs);
				}
			}
			Self::Not { schema, .. } => schema.collect_refs(refs),
			Self::RawRef(name) => refs.raw_names.push((name.span(), name.value())),
			Self::Ref(path) => {
				let key = canonical_path_key(path);
				refs.rust_types.entry(key).or_insert_with(|| path.clone());
			}
		}
	}

	pub fn write_into(&self, b: &mut JsonBuilder) {
		match self {
			Self::Primitive {
				json_type,
				constraints,
			} => {
				b.push_raw("{\"type\":");
				b.push_json_str(json_type);
				constraints.write_into(b);
				b.push_raw("}");
			}
			Self::Array { items, constraints } => {
				b.push_raw("{\"type\":\"array\",\"items\":");
				items.write_into(b);
				constraints.write_into(b);
				b.push_raw("}");
			}
			Self::Map { value, constraints } => {
				b.push_raw("{\"type\":\"object\",\"additionalProperties\":");
				value.write_into(b);
				constraints.write_into(b);
				b.push_raw("}");
			}
			Self::Object {
				props,
				additional_properties,
				constraints,
			} => {
				b.push_raw("{\"type\":\"object\",\"properties\":{");
				let mut required = Vec::new();
				for (i, p) in props.iter().enumerate() {
					if i > 0 {
						b.push_raw(",");
					}
					b.push_json_str(&p.name.value());
					b.push_raw(":");
					if let Some(ref desc) = p.description {
						write_schema_with_description(&p.schema, &desc.value(), b);
					} else {
						p.schema.write_into(b);
					}
					if p.required {
						required.push(p.name.value());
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
				if let Some(ap) = additional_properties {
					b.push_raw(",\"additionalProperties\":");
					ap.write_into(b);
				}
				constraints.write_into(b);
				b.push_raw("}");
			}
			Self::Combined {
				kind,
				schemas,
				discriminator,
				constraints,
			} => {
				b.push_raw("{\"");
				b.push_raw(kind.as_str());
				b.push_raw("\":[");
				for (i, s) in schemas.iter().enumerate() {
					if i > 0 {
						b.push_raw(",");
					}
					s.write_into(b);
				}
				b.push_raw("]");
				if let Some(d) = discriminator {
					b.push_raw(",\"discriminator\":");
					d.write_into(b);
				}
				constraints.write_into(b);
				b.push_raw("}");
			}
			Self::Not {
				schema,
				constraints,
			} => {
				b.push_raw("{\"not\":");
				schema.write_into(b);
				constraints.write_into(b);
				b.push_raw("}");
			}
			Self::RawRef(name) => {
				b.push_raw("{\"$ref\":\"#/components/schemas/");
				b.push_raw(&crate::json::escape_json_str(&name.value()));
				b.push_raw("\"}");
			}
			Self::Ref(path) => {
				b.push_raw("{\"$ref\":\"#/components/schemas/");
				b.push_expr(quote! {
					<#path as ::sdk_firmware::net::http::openapi::OpenApiSchema>::SCHEMA_NAME
				});
				b.push_raw("\"}");
			}
		}
	}
}

pub fn write_schema_with_description(schema: &SchemaExpr, desc: &str, b: &mut JsonBuilder) {
	match schema {
		SchemaExpr::Primitive {
			json_type,
			constraints,
		} => {
			b.push_raw("{\"type\":");
			b.push_json_str(json_type);
			b.push_raw(",\"description\":");
			b.push_json_str(desc);
			constraints.write_into(b);
			b.push_raw("}");
		}
		SchemaExpr::Ref(path) => {
			b.push_raw("{\"description\":");
			b.push_json_str(desc);
			b.push_raw(",\"allOf\":[{\"$ref\":\"#/components/schemas/");
			b.push_expr(quote! {
				<#path as ::sdk_firmware::net::http::openapi::OpenApiSchema>::SCHEMA_NAME
			});
			b.push_raw("\"}]}");
		}
		other => {
			b.push_raw("{\"description\":");
			b.push_json_str(desc);
			b.push_raw(",\"allOf\":[");
			other.write_into(b);
			b.push_raw("]}");
		}
	}
}
