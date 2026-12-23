//! Complete OpenAPI 3.0.3 specification AST, validation (including
//! compile-time drift detection), and static JSON emission.

use std::collections::{BTreeMap, BTreeSet};

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
use syn::ext::IdentExt as _;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{
	Ident, LitBool, LitInt, LitStr, Path, Token, Visibility, braced, bracketed, parenthesized,
	parse_macro_input,
};

use crate::components::{
	ComponentRefs, ComponentsSpec, ContactSpec, ExampleSpec, ExternalDocsSpec, HeaderSpec,
	LicenseSpec, LinkSpec, MediaTypeSpec, SecurityReq, SecuritySchemeSpec, ServerSpec, TagSpec,
	parse_content_map, parse_examples_map, parse_headers_map, parse_links_map, parse_security_list,
	parse_security_schemes_map, parse_server_list, push_opt_bool_field, push_opt_str_field,
	write_component_ref, write_examples_map, write_ext_with_first,
};
use crate::json::{Extensions, JsonBuilder, JsonValueLit};
use crate::schema::{SchemaExpr, SchemaRefs, canonical_path_key};

/// Allowed HTTP methods (uppercase), including OpenAPI 3.0.3 `TRACE`.
pub const ALLOWED_METHODS: &[&str] = &[
	"GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE",
];

/// Default path serving the OpenAPI JSON document.
pub const DEFAULT_SPEC_PATH: &str = "/openapi.json";
/// Default path serving the dynamic Swagger UI.
pub const DEFAULT_DOCS_PATH: &str = "/docs";

/// Input for `openapi! { [pub] (static | const) NAME = { ... }; }`.
pub struct OpenApiInput {
	pub vis: Visibility,
	pub is_static: bool,
	pub name: Ident,
	pub spec: SpecBody,
}

impl Parse for OpenApiInput {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		let vis: Visibility = input.parse()?;
		let is_static = if input.peek(Token![static]) {
			input.parse::<Token![static]>()?;
			true
		} else if input.peek(Token![const]) {
			input.parse::<Token![const]>()?;
			false
		} else {
			return Err(input.error("expected `static` or `const`"));
		};
		let name: Ident = input.parse()?;
		input.parse::<Token![=]>()?;
		let body_content;
		braced!(body_content in input);
		let spec = SpecBody::parse_inner(&body_content, true)?;
		let _ = input.parse::<Option<Token![;]>>()?;
		if !input.is_empty() {
			return Err(input.error("unexpected trailing tokens in openapi! macro"));
		}
		Ok(Self {
			vis,
			is_static,
			name,
			spec,
		})
	}
}

/// Shared OpenAPI 3.0.3 document metadata, components, and paths used by both
/// `openapi!` and `openapi_router!`.
pub struct SpecBody {
	pub title: LitStr,
	pub version: LitStr,
	pub description: Option<LitStr>,
	pub terms_of_service: Option<LitStr>,
	pub contact: Option<ContactSpec>,
	pub license: Option<LicenseSpec>,
	pub info_extensions: Extensions,
	pub spec_path: LitStr,
	pub docs_path: LitStr,
	pub external_docs: Option<ExternalDocsSpec>,
	pub servers: Vec<ServerSpec>,
	pub tags: Vec<TagSpec>,
	pub security_schemes: Vec<(LitStr, SecuritySchemeSpec)>,
	pub security: Option<Vec<SecurityReq>>,
	pub schemas: Vec<Path>,
	pub components: ComponentsSpec,
	pub extensions: Extensions,
	pub paths: Vec<PathEntry>,
}

/// Builder helper so `SpecBody` and `RouterInput` share identical parsing of
/// every OpenAPI 3.0.3 top-level field without duplicating match arms.
#[derive(Default)]
pub struct SpecBodyBuilder {
	title: Option<LitStr>,
	version: Option<LitStr>,
	description: Option<LitStr>,
	terms_of_service: Option<LitStr>,
	contact: Option<ContactSpec>,
	license: Option<LicenseSpec>,
	info_extensions: Extensions,
	spec_path: Option<LitStr>,
	docs_path: Option<LitStr>,
	include_builtin_routes: bool,
	external_docs: Option<ExternalDocsSpec>,
	servers: Vec<ServerSpec>,
	tags: Vec<TagSpec>,
	security_schemes: Vec<(LitStr, SecuritySchemeSpec)>,
	security: Option<Vec<SecurityReq>>,
	schemas: Vec<Path>,
	components: ComponentsSpec,
	extensions: Extensions,
}

impl SpecBodyBuilder {
	pub fn parse_field(&mut self, key: &Ident, input: ParseStream<'_>) -> syn::Result<bool> {
		match key.to_string().as_str() {
			"title" => self.title = Some(input.parse::<LitStr>()?),
			"version" => self.version = Some(input.parse::<LitStr>()?),
			"description" => self.description = Some(input.parse::<LitStr>()?),
			"terms_of_service" => self.terms_of_service = Some(input.parse::<LitStr>()?),
			"contact" => self.contact = Some(ContactSpec::parse_braced(input)?),
			"license" => self.license = Some(LicenseSpec::parse_braced(input)?),
			"info_extensions" => self.info_extensions = Extensions::parse_braced(input)?,
			"spec_path" => {
				let lit: LitStr = input.parse()?;
				validate_leading_slash(&lit)?;
				self.spec_path = Some(lit);
			}
			"docs_path" => {
				let lit: LitStr = input.parse()?;
				validate_leading_slash(&lit)?;
				self.docs_path = Some(lit);
			}
			"include_builtin_routes" => {
				self.include_builtin_routes = input.parse::<LitBool>()?.value();
			}
			"external_docs" => self.external_docs = Some(ExternalDocsSpec::parse_braced(input)?),
			"servers" => self.servers = parse_server_list(input)?,
			"tags" => {
				let content;
				bracketed!(content in input);
				while !content.is_empty() {
					self.tags.push(TagSpec::parse(&content)?);
					if content.peek(Token![,]) {
						content.parse::<Token![,]>()?;
					} else {
						break;
					}
				}
			}
			"security_schemes" => {
				self.security_schemes
					.extend(parse_security_schemes_map(input)?);
			}
			"security" => self.security = Some(parse_security_list(input)?),
			"schemas" => {
				let content;
				bracketed!(content in input);
				let parsed: Punctuated<Path, Token![,]> = Punctuated::parse_terminated(&content)?;
				self.schemas.extend(parsed);
			}
			"components" => self.components = ComponentsSpec::parse_braced(input)?,
			"extensions" => self.extensions = Extensions::parse_braced(input)?,
			_ => return Ok(false),
		}
		Ok(true)
	}

	pub fn finish(self, macro_name: &str, mut paths: Vec<PathEntry>) -> syn::Result<SpecBody> {
		let title = self.title.ok_or_else(|| {
			syn::Error::new(
				Span::call_site(),
				format!("{macro_name} requires `title: \"...\"`"),
			)
		})?;
		let version = self.version.ok_or_else(|| {
			syn::Error::new(
				Span::call_site(),
				format!("{macro_name} requires `version: \"...\"`"),
			)
		})?;
		let spec_path = self
			.spec_path
			.unwrap_or_else(|| LitStr::new(DEFAULT_SPEC_PATH, Span::call_site()));
		let docs_path = self
			.docs_path
			.unwrap_or_else(|| LitStr::new(DEFAULT_DOCS_PATH, Span::call_site()));
		if self.include_builtin_routes {
			inject_builtin_routes(&mut paths, &spec_path, &docs_path);
		}
		let spec = SpecBody {
			title,
			version,
			description: self.description,
			terms_of_service: self.terms_of_service,
			contact: self.contact,
			license: self.license,
			info_extensions: self.info_extensions,
			spec_path,
			docs_path,
			external_docs: self.external_docs,
			servers: self.servers,
			tags: self.tags,
			security_schemes: self.security_schemes,
			security: self.security,
			schemas: self.schemas,
			components: self.components,
			extensions: self.extensions,
			paths,
		};
		validate_spec(&spec)?;
		Ok(spec)
	}
}

impl SpecBody {
	pub fn parse_inner(input: ParseStream<'_>, allow_paths: bool) -> syn::Result<Self> {
		let mut builder = SpecBodyBuilder::default();
		let mut paths = Vec::new();
		while !input.is_empty() {
			let key: Ident = Ident::parse_any(input)?;
			input.parse::<Token![:]>()?;
			if key == "paths" && allow_paths {
				let content;
				braced!(content in input);
				while !content.is_empty() {
					let path_lit: LitStr = content.parse()?;
					validate_path_template(&path_lit.value(), path_lit.span())?;
					content.parse::<Token![=>]>()?;
					let item_content;
					braced!(item_content in content);
					paths.push(PathEntry::parse_inner(path_lit, &item_content)?);
					if content.peek(Token![,]) {
						content.parse::<Token![,]>()?;
					} else {
						break;
					}
				}
			} else if !builder.parse_field(&key, input)? {
				return Err(syn::Error::new(
					key.span(),
					format!("unknown openapi field `{key}`"),
				));
			}
			let _ = input.parse::<Option<Token![,]>>()?;
		}
		builder.finish("openapi!", paths)
	}
}

fn inject_builtin_routes(paths: &mut Vec<PathEntry>, spec_path: &LitStr, docs_path: &LitStr) {
	let spec_key = spec_path.value();
	if !has_get_operation(paths, &spec_key) {
		push_builtin_get(
			paths,
			spec_path.clone(),
			OperationSpec {
				summary: Some(LitStr::new(
					"OpenAPI 3.0.3 specification",
					Span::call_site(),
				)),
				description: None,
				operation_id: None,
				tags: Vec::new(),
				external_docs: None,
				deprecated: false,
				servers: Vec::new(),
				security: None,
				params: Vec::new(),
				request_body: None,
				responses: vec![(
					ResponseStatus::Code(200),
					ResponseSpec::Inline {
						description: LitStr::new("OpenAPI JSON document", Span::call_site()),
						headers: Vec::new(),
						content: vec![(
							LitStr::new("application/json", Span::call_site()),
							MediaTypeSpec::default(),
						)],
						links: Vec::new(),
						extensions: Extensions::default(),
					},
				)],
				callbacks: Vec::new(),
				extensions: Extensions::default(),
			},
		);
	}

	let docs_key = docs_path.value();
	if !has_get_operation(paths, &docs_key) {
		push_builtin_get(
			paths,
			docs_path.clone(),
			OperationSpec {
				summary: Some(LitStr::new("Swagger UI documentation", Span::call_site())),
				description: None,
				operation_id: None,
				tags: Vec::new(),
				external_docs: None,
				deprecated: false,
				servers: Vec::new(),
				security: None,
				params: Vec::new(),
				request_body: None,
				responses: vec![
					(
						ResponseStatus::Code(200),
						ResponseSpec::Inline {
							description: LitStr::new("Swagger UI HTML page", Span::call_site()),
							headers: Vec::new(),
							content: vec![(
								LitStr::new("text/html", Span::call_site()),
								MediaTypeSpec::default(),
							)],
							links: Vec::new(),
							extensions: Extensions::default(),
						},
					),
					(
						ResponseStatus::Code(302),
						ResponseSpec::Inline {
							description: LitStr::new(
								"Redirect to trailing-slash Swagger UI path",
								Span::call_site(),
							),
							headers: Vec::new(),
							content: Vec::new(),
							links: Vec::new(),
							extensions: Extensions::default(),
						},
					),
				],
				callbacks: Vec::new(),
				extensions: Extensions::default(),
			},
		);
	}
}

fn has_get_operation(paths: &[PathEntry], target: &str) -> bool {
	paths.iter().any(|entry| {
		entry.path.value() == target && entry.operations.iter().any(|(_, m, _)| *m == "GET")
	})
}

fn push_builtin_get(paths: &mut Vec<PathEntry>, path: LitStr, op: OperationSpec) {
	let key = path.value();
	if let Some(entry) = paths.iter_mut().find(|e| e.path.value() == key) {
		entry.operations.push((Span::call_site(), "GET", op));
	} else {
		let mut entry = PathEntry::empty(path);
		entry.operations.push((Span::call_site(), "GET", op));
		paths.push(entry);
	}
}

/// OpenAPI Path Item Object (shared path-level fields + HTTP operations).
pub struct PathEntry {
	pub path: LitStr,
	pub summary: Option<LitStr>,
	pub description: Option<LitStr>,
	pub servers: Vec<ServerSpec>,
	pub params: Vec<ParamSpec>,
	pub extensions: Extensions,
	pub operations: Vec<(Span, &'static str, OperationSpec)>,
}

impl PathEntry {
	pub fn empty(path: LitStr) -> Self {
		Self {
			path,
			summary: None,
			description: None,
			servers: Vec::new(),
			params: Vec::new(),
			extensions: Extensions::default(),
			operations: Vec::new(),
		}
	}

	pub fn parse_inner(path: LitStr, input: ParseStream<'_>) -> syn::Result<Self> {
		let mut entry = Self::empty(path);
		while !input.is_empty() {
			let ident: Ident = Ident::parse_any(input)?;
			if input.peek(Token![:]) {
				input.parse::<Token![:]>()?;
				match ident.to_string().as_str() {
					"summary" => entry.summary = Some(input.parse()?),
					"description" => entry.description = Some(input.parse()?),
					"servers" => entry.servers = parse_server_list(input)?,
					"params" => entry.params = parse_params_block(input)?,
					"extensions" => entry.extensions = Extensions::parse_braced(input)?,
					other => {
						return Err(syn::Error::new(
							ident.span(),
							format!("unknown path item field `{other}`"),
						));
					}
				}
			} else {
				let method = validate_method(&ident)?;
				let op_content;
				braced!(op_content in input);
				let op = OperationSpec::parse(&op_content)?;
				entry.operations.push((ident.span(), method, op));
			}
			let _ = input.parse::<Option<Token![,]>>()?;
		}
		Ok(entry)
	}
}

/// OpenAPI Callback Object or `$ref`.
pub enum CallbackSpec {
	Ref(LitStr),
	Inline(Vec<(LitStr, PathEntry)>),
}

impl Parse for CallbackSpec {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		if input.peek(Token![ref]) {
			input.parse::<Token![ref]>()?;
			return Ok(Self::Ref(input.parse()?));
		}
		let inner;
		braced!(inner in input);
		let mut entries = Vec::new();
		while !inner.is_empty() {
			let expr: LitStr = inner.parse()?;
			inner.parse::<Token![=>]>()?;
			let item;
			braced!(item in inner);
			entries.push((expr.clone(), PathEntry::parse_inner(expr, &item)?));
			let _ = inner.parse::<Option<Token![,]>>()?;
		}
		Ok(Self::Inline(entries))
	}
}

pub fn parse_callbacks_map(input: ParseStream<'_>) -> syn::Result<Vec<(LitStr, CallbackSpec)>> {
	let inner;
	braced!(inner in input);
	let mut out = Vec::new();
	while !inner.is_empty() {
		let name: LitStr = inner.parse()?;
		inner.parse::<Token![:]>()?;
		out.push((name, CallbackSpec::parse(&inner)?));
		let _ = inner.parse::<Option<Token![,]>>()?;
	}
	Ok(out)
}

/// Metadata for one HTTP operation (`GET`, `POST`, ..., `TRACE`).
pub struct OperationSpec {
	pub summary: Option<LitStr>,
	pub description: Option<LitStr>,
	pub operation_id: Option<LitStr>,
	pub tags: Vec<LitStr>,
	pub external_docs: Option<ExternalDocsSpec>,
	pub deprecated: bool,
	pub servers: Vec<ServerSpec>,
	pub security: Option<Vec<SecurityReq>>,
	pub params: Vec<ParamSpec>,
	pub request_body: Option<RequestBodySpec>,
	pub responses: Vec<(ResponseStatus, ResponseSpec)>,
	pub callbacks: Vec<(LitStr, CallbackSpec)>,
	pub extensions: Extensions,
}

impl Parse for OperationSpec {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		let mut summary = None;
		let mut description = None;
		let mut operation_id = None;
		let mut tags = Vec::new();
		let mut external_docs = None;
		let mut deprecated = false;
		let mut servers = Vec::new();
		let mut security = None;
		let mut params = Vec::new();
		let mut request_body = None;
		let mut responses = Vec::new();
		let mut callbacks = Vec::new();
		let mut extensions = Extensions::default();

		while !input.is_empty() {
			let key: Ident = Ident::parse_any(input)?;
			input.parse::<Token![:]>()?;
			match key.to_string().as_str() {
				"summary" => summary = Some(input.parse()?),
				"description" => description = Some(input.parse()?),
				"operation_id" => operation_id = Some(input.parse()?),
				"deprecated" => deprecated = input.parse::<LitBool>()?.value(),
				"external_docs" => external_docs = Some(ExternalDocsSpec::parse_braced(input)?),
				"servers" => servers = parse_server_list(input)?,
				"security" => security = Some(parse_security_list(input)?),
				"tags" => {
					let content;
					bracketed!(content in input);
					let parsed: Punctuated<LitStr, Token![,]> =
						Punctuated::parse_terminated(&content)?;
					tags.extend(parsed);
				}
				"params" => params = parse_params_block(input)?,
				"request_body" => request_body = Some(RequestBodySpec::parse(input)?),
				"responses" => {
					let content;
					braced!(content in input);
					while !content.is_empty() {
						let status = ResponseStatus::parse(&content)?;
						content.parse::<Token![=>]>()?;
						let resp = ResponseSpec::parse_unnamed(&content)?;
						responses.push((status, resp));
						let _ = content.parse::<Option<Token![,]>>()?;
					}
				}
				"callbacks" => callbacks = parse_callbacks_map(input)?,
				"extensions" => extensions = Extensions::parse_braced(input)?,
				other => {
					return Err(syn::Error::new(
						key.span(),
						format!("unknown operation field `{other}`"),
					));
				}
			}
			let _ = input.parse::<Option<Token![,]>>()?;
		}

		Ok(Self {
			summary,
			description,
			operation_id,
			tags,
			external_docs,
			deprecated,
			servers,
			security,
			params,
			request_body,
			responses,
			callbacks,
			extensions,
		})
	}
}

fn parse_params_block(input: ParseStream<'_>) -> syn::Result<Vec<ParamSpec>> {
	let content;
	braced!(content in input);
	let mut params = Vec::new();
	while !content.is_empty() {
		params.push(ParamSpec::parse(&content)?);
		let _ = content.parse::<Option<Token![,]>>()?;
	}
	Ok(params)
}

/// Parameter location (`path`, `query`, `header`, `cookie`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ParamLocation {
	Path,
	Query,
	Header,
	Cookie,
}

impl ParamLocation {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Path => "path",
			Self::Query => "query",
			Self::Header => "header",
			Self::Cookie => "cookie",
		}
	}
}

/// Single OpenAPI 3.0.3 operation/path parameter or `$ref`.
pub enum ParamSpec {
	Ref(LitStr),
	Inline {
		location: ParamLocation,
		name: LitStr,
		schema: SchemaExpr,
		required: bool,
		deprecated: Option<bool>,
		allow_empty_value: Option<bool>,
		allow_reserved: Option<bool>,
		style: Option<LitStr>,
		explode: Option<bool>,
		description: Option<LitStr>,
		example: Option<JsonValueLit>,
		examples: Vec<(LitStr, ExampleSpec)>,
		extensions: Extensions,
	},
}

impl Parse for ParamSpec {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		if input.peek(Token![ref]) {
			input.parse::<Token![ref]>()?;
			return Ok(Self::Ref(input.parse()?));
		}
		let loc_ident: Ident = input.parse()?;
		let location = match loc_ident.to_string().as_str() {
			"path" => ParamLocation::Path,
			"query" => ParamLocation::Query,
			"header" => ParamLocation::Header,
			"cookie" => ParamLocation::Cookie,
			other => {
				return Err(syn::Error::new(
					loc_ident.span(),
					format!("expected `path`, `query`, `header`, or `cookie`, got `{other}`"),
				));
			}
		};
		let name: LitStr = input.parse()?;
		input.parse::<Token![:]>()?;

		if input.peek(syn::token::Brace) {
			let inner;
			braced!(inner in input);
			let mut schema = None;
			let mut required = matches!(location, ParamLocation::Path);
			let mut deprecated = None;
			let mut allow_empty_value = None;
			let mut allow_reserved = None;
			let mut style = None;
			let mut explode = None;
			let mut description = None;
			let mut example = None;
			let mut examples = Vec::new();
			let mut extensions = Extensions::default();
			while !inner.is_empty() {
				let k: Ident = Ident::parse_any(&inner)?;
				inner.parse::<Token![:]>()?;
				match k.to_string().as_str() {
					"schema" => schema = Some(SchemaExpr::parse(&inner)?),
					"required" => {
						let v = inner.parse::<LitBool>()?.value();
						required = if matches!(location, ParamLocation::Path) {
							true
						} else {
							v
						};
					}
					"deprecated" => deprecated = Some(inner.parse::<LitBool>()?.value()),
					"allow_empty_value" => {
						allow_empty_value = Some(inner.parse::<LitBool>()?.value())
					}
					"allow_reserved" => allow_reserved = Some(inner.parse::<LitBool>()?.value()),
					"style" => style = Some(inner.parse()?),
					"explode" => explode = Some(inner.parse::<LitBool>()?.value()),
					"description" => description = Some(inner.parse()?),
					"example" => example = Some(JsonValueLit::parse(&inner)?),
					"examples" => examples = parse_examples_map(&inner)?,
					"extensions" => extensions = Extensions::parse_braced(&inner)?,
					other => {
						return Err(syn::Error::new(
							k.span(),
							format!("unknown parameter field `{other}`"),
						));
					}
				}
				let _ = inner.parse::<Option<Token![,]>>()?;
			}
			let schema = schema.ok_or_else(|| {
				syn::Error::new(name.span(), "braced parameter requires `schema: ...`")
			})?;
			return Ok(Self::Inline {
				location,
				name,
				schema,
				required,
				deprecated,
				allow_empty_value,
				allow_reserved,
				style,
				explode,
				description,
				example,
				examples,
				extensions,
			});
		}

		// Legacy shorthand: `query "limit": integer required "Limit"`.
		let schema = SchemaExpr::parse(input)?;
		let mut required = matches!(location, ParamLocation::Path);
		if input.peek(Ident) {
			let kw: Ident = input.parse()?;
			if kw == "required" {
				required = true;
			} else {
				return Err(syn::Error::new(
					kw.span(),
					format!("expected `required` or description string, got `{kw}`"),
				));
			}
		}
		let description = if input.peek(LitStr) {
			Some(input.parse()?)
		} else {
			None
		};
		Ok(Self::Inline {
			location,
			name,
			schema,
			required,
			deprecated: None,
			allow_empty_value: None,
			allow_reserved: None,
			style: None,
			explode: None,
			description,
			example: None,
			examples: Vec::new(),
			extensions: Extensions::default(),
		})
	}
}

/// OpenAPI 3.0.3 `requestBody` declaration (shorthand tuple, braced
/// multi-content-type object, or component `$ref`).
pub enum RequestBodySpec {
	Ref(LitStr),
	Inline {
		required: bool,
		description: Option<LitStr>,
		content: Vec<(LitStr, MediaTypeSpec)>,
		extensions: Extensions,
	},
}

impl Parse for RequestBodySpec {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		if input.peek(Token![ref]) {
			input.parse::<Token![ref]>()?;
			return Ok(Self::Ref(input.parse()?));
		}
		if input.peek(syn::token::Paren) {
			let inner;
			parenthesized!(inner in input);
			let content_type: LitStr = inner.parse()?;
			let mut required = true;
			let mut description = None;
			let mut media = MediaTypeSpec::default();
			while inner.peek(Token![,]) {
				inner.parse::<Token![,]>()?;
				if inner.is_empty() {
					break;
				}
				let key: Ident = Ident::parse_any(&inner)?;
				inner.parse::<Token![:]>()?;
				match key.to_string().as_str() {
					"required" => required = inner.parse::<LitBool>()?.value(),
					"description" => description = Some(inner.parse()?),
					"schema" => media.schema = Some(SchemaExpr::parse(&inner)?),
					"example" => media.example = Some(JsonValueLit::parse(&inner)?),
					"examples" => media.examples = parse_examples_map(&inner)?,
					other => {
						return Err(syn::Error::new(
							key.span(),
							format!("unknown request_body field `{other}`"),
						));
					}
				}
			}
			return Ok(Self::Inline {
				required,
				description,
				content: vec![(content_type, media)],
				extensions: Extensions::default(),
			});
		}

		let inner;
		braced!(inner in input);
		let mut required = true;
		let mut description = None;
		let mut content = Vec::new();
		let mut extensions = Extensions::default();
		while !inner.is_empty() {
			let key: Ident = Ident::parse_any(&inner)?;
			inner.parse::<Token![:]>()?;
			match key.to_string().as_str() {
				"required" => required = inner.parse::<LitBool>()?.value(),
				"description" => description = Some(inner.parse()?),
				"content" => content = parse_content_map(&inner)?,
				"extensions" => extensions = Extensions::parse_braced(&inner)?,
				other => {
					return Err(syn::Error::new(
						key.span(),
						format!("unknown request_body field `{other}`"),
					));
				}
			}
			let _ = inner.parse::<Option<Token![,]>>()?;
		}
		if content.is_empty() {
			return Err(syn::Error::new(
				Span::call_site(),
				"request_body requires non-empty `content: { ... }`",
			));
		}
		Ok(Self::Inline {
			required,
			description,
			content,
			extensions,
		})
	}
}

/// Response status key (`100..=599`, `default`, or `"1XX"`..`"5XX"`).
#[derive(Clone)]
pub enum ResponseStatus {
	Code(u16),
	Default,
	Range(String),
}

impl ResponseStatus {
	pub fn as_key(&self) -> String {
		match self {
			Self::Code(c) => c.to_string(),
			Self::Default => "default".to_owned(),
			Self::Range(r) => r.clone(),
		}
	}
}

impl Parse for ResponseStatus {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		if input.peek(LitInt) {
			let lit: LitInt = input.parse()?;
			let code = lit.base10_parse::<u16>()?;
			if !(100..=599).contains(&code) {
				return Err(syn::Error::new(
					lit.span(),
					format!("HTTP response status code `{code}` must be in 100..=599"),
				));
			}
			return Ok(Self::Code(code));
		}
		if input.peek(LitStr) {
			let lit: LitStr = input.parse()?;
			let s = lit.value();
			if s == "default" {
				return Ok(Self::Default);
			}
			if s.len() == 3 && matches!(s.as_bytes()[0], b'1'..=b'5') && &s[1..] == "XX" {
				return Ok(Self::Range(s));
			}
			return Err(syn::Error::new(
				lit.span(),
				format!(
					"invalid OpenAPI response status `{s}`; expected `default` or `1XX`..`5XX`"
				),
			));
		}
		let kw: Ident = Ident::parse_any(input)?;
		if kw == "default" {
			return Ok(Self::Default);
		}
		Err(syn::Error::new(
			kw.span(),
			format!(
				"invalid response status `{kw}`; expected 100..=599, `default`, or `\"1XX\"`..`\"5XX\"`"
			),
		))
	}
}

/// OpenAPI 3.0.3 response declaration (shorthand tuple, braced object, or
/// `$ref`).
pub enum ResponseSpec {
	Ref(LitStr),
	Inline {
		description: LitStr,
		headers: Vec<(LitStr, HeaderSpec)>,
		content: Vec<(LitStr, MediaTypeSpec)>,
		links: Vec<(LitStr, LinkSpec)>,
		extensions: Extensions,
	},
}

impl ResponseSpec {
	pub fn parse_unnamed(input: ParseStream<'_>) -> syn::Result<Self> {
		if input.peek(Token![ref]) {
			input.parse::<Token![ref]>()?;
			return Ok(Self::Ref(input.parse()?));
		}
		if input.peek(syn::token::Paren) {
			let inner;
			parenthesized!(inner in input);
			let description: LitStr = inner.parse()?;
			let mut content_type = None;
			let mut media = MediaTypeSpec::default();
			while inner.peek(Token![,]) {
				inner.parse::<Token![,]>()?;
				if inner.is_empty() {
					break;
				}
				if inner.peek(LitStr) && content_type.is_none() {
					content_type = Some(inner.parse::<LitStr>()?);
				} else {
					let field: Ident = Ident::parse_any(&inner)?;
					inner.parse::<Token![:]>()?;
					match field.to_string().as_str() {
						"schema" => media.schema = Some(SchemaExpr::parse(&inner)?),
						"content_type" => content_type = Some(inner.parse()?),
						"example" => media.example = Some(JsonValueLit::parse(&inner)?),
						"examples" => media.examples = parse_examples_map(&inner)?,
						other => {
							return Err(syn::Error::new(
								field.span(),
								format!("unknown response field `{other}`"),
							));
						}
					}
				}
			}
			let content = match content_type {
				Some(ct) => vec![(ct, media)],
				None => Vec::new(),
			};
			return Ok(Self::Inline {
				description,
				headers: Vec::new(),
				content,
				links: Vec::new(),
				extensions: Extensions::default(),
			});
		}

		let inner;
		braced!(inner in input);
		let mut description = None;
		let mut headers = Vec::new();
		let mut content = Vec::new();
		let mut links = Vec::new();
		let mut extensions = Extensions::default();
		while !inner.is_empty() {
			let key: Ident = Ident::parse_any(&inner)?;
			inner.parse::<Token![:]>()?;
			match key.to_string().as_str() {
				"description" => description = Some(inner.parse()?),
				"headers" => headers = parse_headers_map(&inner)?,
				"content" => content = parse_content_map(&inner)?,
				"links" => links = parse_links_map(&inner)?,
				"extensions" => extensions = Extensions::parse_braced(&inner)?,
				other => {
					return Err(syn::Error::new(
						key.span(),
						format!("unknown response field `{other}`"),
					));
				}
			}
			let _ = inner.parse::<Option<Token![,]>>()?;
		}
		let description = description.ok_or_else(|| {
			syn::Error::new(
				Span::call_site(),
				"braced response requires `description: \"...\"`",
			)
		})?;
		Ok(Self::Inline {
			description,
			headers,
			content,
			links,
			extensions,
		})
	}
}

pub fn validate_leading_slash(lit: &LitStr) -> syn::Result<()> {
	if !lit.value().starts_with('/') {
		return Err(syn::Error::new(
			lit.span(),
			"OpenAPI path must start with `/`",
		));
	}
	Ok(())
}

/// Validates an OpenAPI path template and returns extracted `{param}` names.
pub fn validate_path_template(path: &str, span: Span) -> syn::Result<Vec<String>> {
	if !path.starts_with('/') {
		return Err(syn::Error::new(span, "OpenAPI path must start with `/`"));
	}
	let mut params = Vec::new();
	let mut in_brace = false;
	let mut current = String::new();
	for ch in path.chars() {
		match ch {
			'{' => {
				if in_brace {
					return Err(syn::Error::new(span, "nested `{` in OpenAPI path template"));
				}
				in_brace = true;
				current.clear();
			}
			'}' => {
				if !in_brace {
					return Err(syn::Error::new(
						span,
						"unmatched `}` in OpenAPI path template",
					));
				}
				if current.is_empty() {
					return Err(syn::Error::new(
						span,
						"empty `{}` parameter in OpenAPI path template",
					));
				}
				params.push(std::mem::take(&mut current));
				in_brace = false;
			}
			c if in_brace => {
				if c == '/' {
					return Err(syn::Error::new(
						span,
						"`/` is not allowed inside a `{param}` segment",
					));
				}
				current.push(c);
			}
			_ => {}
		}
	}
	if in_brace {
		return Err(syn::Error::new(
			span,
			"unclosed `{` in OpenAPI path template",
		));
	}
	Ok(params)
}

pub fn validate_method(ident: &Ident) -> syn::Result<&'static str> {
	let upper = ident.to_string().to_ascii_uppercase();
	for &allowed in ALLOWED_METHODS {
		if upper == allowed {
			return Ok(allowed);
		}
	}
	Err(syn::Error::new(
		ident.span(),
		format!(
			"unsupported HTTP method `{ident}`; expected one of {}",
			ALLOWED_METHODS.join(", ")
		),
	))
}

/// Performs compile-time structural and drift checks across the entire spec.
pub fn validate_spec(spec: &SpecBody) -> syn::Result<()> {
	let mut seen_ops = BTreeSet::new();
	let mut seen_op_ids = BTreeSet::new();
	let mut security_names = BTreeSet::new();
	for (k, _) in &spec.security_schemes {
		security_names.insert(k.value());
	}
	for (k, _) in &spec.components.security_schemes {
		security_names.insert(k.value());
	}

	let declared_schemas: BTreeSet<String> = spec
		.components
		.schemas
		.iter()
		.map(|(k, _)| k.value())
		.collect();
	let declared_params: BTreeSet<String> = spec
		.components
		.parameters
		.iter()
		.map(|(k, _)| k.value())
		.collect();
	let declared_responses: BTreeSet<String> = spec
		.components
		.responses
		.iter()
		.map(|(k, _)| k.value())
		.collect();
	let declared_bodies: BTreeSet<String> = spec
		.components
		.request_bodies
		.iter()
		.map(|(k, _)| k.value())
		.collect();
	let declared_headers: BTreeSet<String> = spec
		.components
		.headers
		.iter()
		.map(|(k, _)| k.value())
		.collect();
	let declared_examples: BTreeSet<String> = spec
		.components
		.examples
		.iter()
		.map(|(k, _)| k.value())
		.collect();
	let declared_links: BTreeSet<String> = spec
		.components
		.links
		.iter()
		.map(|(k, _)| k.value())
		.collect();
	let declared_callbacks: BTreeSet<String> = spec
		.components
		.callbacks
		.iter()
		.map(|(k, _)| k.value())
		.collect();

	if let Some(ref reqs) = spec.security {
		validate_security_reqs(reqs, &security_names)?;
	}

	let mut schema_refs = SchemaRefs::default();
	let mut comp_refs = ComponentRefs::default();

	for (_, s) in &spec.components.schemas {
		s.collect_refs(&mut schema_refs);
	}
	for (_, p) in &spec.components.parameters {
		collect_param_refs(p, &mut schema_refs, &mut comp_refs);
	}
	for (_, r) in &spec.components.responses {
		collect_response_refs(r, &mut schema_refs, &mut comp_refs);
	}
	for (_, b) in &spec.components.request_bodies {
		collect_body_refs(b, &mut schema_refs, &mut comp_refs);
	}
	for (_, h) in &spec.components.headers {
		h.collect_refs(&mut schema_refs, &mut comp_refs);
	}
	for (_, cb) in &spec.components.callbacks {
		collect_callback_refs(cb, &mut schema_refs, &mut comp_refs);
	}

	for entry in &spec.paths {
		let p = entry.path.value();
		let template_params: BTreeSet<String> = validate_path_template(&p, entry.path.span())?
			.into_iter()
			.collect();

		for param in &entry.params {
			validate_path_param_match(param, &template_params, &p)?;
			collect_param_refs(param, &mut schema_refs, &mut comp_refs);
		}

		for (span, method, op) in &entry.operations {
			if !seen_ops.insert(((*method).to_owned(), p.clone())) {
				return Err(syn::Error::new(
					*span,
					format!("duplicate OpenAPI operation `{method} {p}`"),
				));
			}
			if let Some(ref oid) = op.operation_id
				&& !seen_op_ids.insert(oid.value())
			{
				return Err(syn::Error::new(
					oid.span(),
					format!("duplicate OpenAPI operationId `{}`", oid.value()),
				));
			}
			if let Some(ref reqs) = op.security {
				validate_security_reqs(reqs, &security_names)?;
			}
			for param in &op.params {
				validate_path_param_match(param, &template_params, &p)?;
				collect_param_refs(param, &mut schema_refs, &mut comp_refs);
			}
			if let Some(ref rb) = op.request_body {
				collect_body_refs(rb, &mut schema_refs, &mut comp_refs);
			}
			for (_, resp) in &op.responses {
				collect_response_refs(resp, &mut schema_refs, &mut comp_refs);
			}
			for (_, cb) in &op.callbacks {
				collect_callback_refs(cb, &mut schema_refs, &mut comp_refs);
			}
		}
	}

	check_refs_exist("schemas", &schema_refs.raw_names, &declared_schemas)?;
	check_refs_exist("parameters", &comp_refs.parameters, &declared_params)?;
	check_refs_exist("responses", &comp_refs.responses, &declared_responses)?;
	check_refs_exist("requestBodies", &comp_refs.request_bodies, &declared_bodies)?;
	check_refs_exist("headers", &comp_refs.headers, &declared_headers)?;
	check_refs_exist("examples", &comp_refs.examples, &declared_examples)?;
	check_refs_exist("links", &comp_refs.links, &declared_links)?;
	check_refs_exist("callbacks", &comp_refs.callbacks, &declared_callbacks)?;

	Ok(())
}

fn validate_security_reqs(reqs: &[SecurityReq], declared: &BTreeSet<String>) -> syn::Result<()> {
	for req in reqs {
		for (name, _) in &req.0 {
			if !declared.contains(&name.value()) {
				return Err(syn::Error::new(
					name.span(),
					format!(
						"undeclared security scheme `{}` (declare it in `security_schemes` or `components.security_schemes`)",
						name.value()
					),
				));
			}
		}
	}
	Ok(())
}

fn validate_path_param_match(
	param: &ParamSpec,
	template_params: &BTreeSet<String>,
	path: &str,
) -> syn::Result<()> {
	if let ParamSpec::Inline {
		location: ParamLocation::Path,
		name,
		..
	} = param
		&& !template_params.contains(&name.value())
	{
		return Err(syn::Error::new(
			name.span(),
			format!(
				"path parameter `{}` does not match any `{{param}}` placeholder in `{path}`",
				name.value()
			),
		));
	}
	Ok(())
}

fn check_refs_exist(
	section: &str,
	refs: &[(Span, String)],
	declared: &BTreeSet<String>,
) -> syn::Result<()> {
	for (span, name) in refs {
		if !declared.contains(name) {
			return Err(syn::Error::new(
				*span,
				format!("undeclared component reference `#/components/{section}/{name}`"),
			));
		}
	}
	Ok(())
}

fn collect_param_refs(param: &ParamSpec, sr: &mut SchemaRefs, cr: &mut ComponentRefs) {
	match param {
		ParamSpec::Ref(n) => cr.parameters.push((n.span(), n.value())),
		ParamSpec::Inline {
			schema, examples, ..
		} => {
			schema.collect_refs(sr);
			for (_, ex) in examples {
				if let ExampleSpec::Ref(n) = ex {
					cr.examples.push((n.span(), n.value()));
				}
			}
		}
	}
}

fn collect_body_refs(body: &RequestBodySpec, sr: &mut SchemaRefs, cr: &mut ComponentRefs) {
	match body {
		RequestBodySpec::Ref(n) => cr.request_bodies.push((n.span(), n.value())),
		RequestBodySpec::Inline { content, .. } => {
			for (_, media) in content {
				media.collect_refs(sr, cr);
			}
		}
	}
}

fn collect_response_refs(resp: &ResponseSpec, sr: &mut SchemaRefs, cr: &mut ComponentRefs) {
	match resp {
		ResponseSpec::Ref(n) => cr.responses.push((n.span(), n.value())),
		ResponseSpec::Inline {
			headers,
			content,
			links,
			..
		} => {
			for (_, h) in headers {
				h.collect_refs(sr, cr);
			}
			for (_, m) in content {
				m.collect_refs(sr, cr);
			}
			for (_, l) in links {
				if let LinkSpec::Ref(n) = l {
					cr.links.push((n.span(), n.value()));
				}
			}
		}
	}
}

fn collect_callback_refs(cb: &CallbackSpec, sr: &mut SchemaRefs, cr: &mut ComponentRefs) {
	match cb {
		CallbackSpec::Ref(n) => cr.callbacks.push((n.span(), n.value())),
		CallbackSpec::Inline(entries) => {
			for (_, path_item) in entries {
				for p in &path_item.params {
					collect_param_refs(p, sr, cr);
				}
				for (_, _, op) in &path_item.operations {
					for p in &op.params {
						collect_param_refs(p, sr, cr);
					}
					if let Some(ref rb) = op.request_body {
						collect_body_refs(rb, sr, cr);
					}
					for (_, r) in &op.responses {
						collect_response_refs(r, sr, cr);
					}
				}
			}
		}
	}
}

/// Emits a `const`-evaluable `&'static [u8]` containing the OpenAPI 3.0.3 JSON.
pub fn emit_openapi_json(spec: &SpecBody) -> TokenStream2 {
	let mut b = JsonBuilder::new();
	let mut schema_refs = SchemaRefs::default();
	let mut comp_refs = ComponentRefs::default();
	for p in &spec.schemas {
		let key = canonical_path_key(p);
		schema_refs
			.rust_types
			.entry(key)
			.or_insert_with(|| p.clone());
	}
	for p in &spec.components.rust_schemas {
		let key = canonical_path_key(p);
		schema_refs
			.rust_types
			.entry(key)
			.or_insert_with(|| p.clone());
	}
	for (_, s) in &spec.components.schemas {
		s.collect_refs(&mut schema_refs);
	}
	for (_, p) in &spec.components.parameters {
		collect_param_refs(p, &mut schema_refs, &mut comp_refs);
	}
	for (_, r) in &spec.components.responses {
		collect_response_refs(r, &mut schema_refs, &mut comp_refs);
	}
	for (_, rb) in &spec.components.request_bodies {
		collect_body_refs(rb, &mut schema_refs, &mut comp_refs);
	}
	for (_, h) in &spec.components.headers {
		h.collect_refs(&mut schema_refs, &mut comp_refs);
	}
	for (_, cb) in &spec.components.callbacks {
		collect_callback_refs(cb, &mut schema_refs, &mut comp_refs);
	}
	for entry in &spec.paths {
		for p in &entry.params {
			collect_param_refs(p, &mut schema_refs, &mut comp_refs);
		}
		for (_, _, op) in &entry.operations {
			for p in &op.params {
				collect_param_refs(p, &mut schema_refs, &mut comp_refs);
			}
			if let Some(ref rb) = op.request_body {
				collect_body_refs(rb, &mut schema_refs, &mut comp_refs);
			}
			for (_, r) in &op.responses {
				collect_response_refs(r, &mut schema_refs, &mut comp_refs);
			}
			for (_, cb) in &op.callbacks {
				collect_callback_refs(cb, &mut schema_refs, &mut comp_refs);
			}
		}
	}

	b.push_raw("{\"openapi\":\"3.0.3\",\"info\":{\"title\":");
	b.push_json_str(&spec.title.value());
	b.push_raw(",\"version\":");
	b.push_json_str(&spec.version.value());
	if let Some(ref desc) = spec.description {
		b.push_raw(",\"description\":");
		b.push_json_str(&desc.value());
	}
	if let Some(ref tos) = spec.terms_of_service {
		b.push_raw(",\"termsOfService\":");
		b.push_json_str(&tos.value());
	}
	if let Some(ref contact) = spec.contact {
		b.push_raw(",\"contact\":");
		contact.write_into(&mut b);
	}
	if let Some(ref license) = spec.license {
		b.push_raw(",\"license\":");
		license.write_into(&mut b);
	}
	spec.info_extensions.write_fields_into(&mut b);
	b.push_raw("}");

	if !spec.servers.is_empty() {
		write_servers(&mut b, &spec.servers);
	}
	if !spec.tags.is_empty() {
		b.push_raw(",\"tags\":[");
		for (i, tag) in spec.tags.iter().enumerate() {
			if i > 0 {
				b.push_raw(",");
			}
			tag.write_into(&mut b);
		}
		b.push_raw("]");
	}
	if let Some(ref reqs) = spec.security {
		write_security(&mut b, reqs);
	}
	if let Some(ref ext) = spec.external_docs {
		b.push_raw(",\"externalDocs\":");
		ext.write_into(&mut b);
	}

	b.push_raw(",\"paths\":{");
	for (pi, entry) in spec.paths.iter().enumerate() {
		if pi > 0 {
			b.push_raw(",");
		}
		b.push_json_str(&entry.path.value());
		b.push_raw(":");
		write_path_item(&mut b, entry);
	}
	b.push_raw("}");

	let has_security =
		!spec.security_schemes.is_empty() || !spec.components.security_schemes.is_empty();
	if has_security || !spec.components.is_empty(schema_refs.rust_types.len()) {
		write_components(&mut b, spec, &schema_refs.rust_types);
	}
	spec.extensions.write_fields_into(&mut b);
	b.push_raw("}");

	b.emit_static_bytes()
}

fn write_servers(b: &mut JsonBuilder, servers: &[ServerSpec]) {
	b.push_raw(",\"servers\":[");
	for (i, s) in servers.iter().enumerate() {
		if i > 0 {
			b.push_raw(",");
		}
		s.write_into(b);
	}
	b.push_raw("]");
}

fn write_security(b: &mut JsonBuilder, reqs: &[SecurityReq]) {
	b.push_raw(",\"security\":[");
	for (i, r) in reqs.iter().enumerate() {
		if i > 0 {
			b.push_raw(",");
		}
		r.write_into(b);
	}
	b.push_raw("]");
}

fn write_path_item(b: &mut JsonBuilder, entry: &PathEntry) {
	b.push_raw("{");
	let mut first = true;
	push_opt_str_field(b, &mut first, "summary", entry.summary.as_ref());
	push_opt_str_field(b, &mut first, "description", entry.description.as_ref());
	if !entry.servers.is_empty() {
		if !first {
			b.push_raw(",");
		}
		first = false;
		b.push_raw("\"servers\":[");
		for (i, s) in entry.servers.iter().enumerate() {
			if i > 0 {
				b.push_raw(",");
			}
			s.write_into(b);
		}
		b.push_raw("]");
	}
	if !entry.params.is_empty() {
		if !first {
			b.push_raw(",");
		}
		first = false;
		write_params_array(b, &entry.params);
	}
	for (_, method, op) in &entry.operations {
		if !first {
			b.push_raw(",");
		}
		first = false;
		b.push_json_str(&method.to_ascii_lowercase());
		b.push_raw(":");
		write_operation(b, op);
	}
	write_ext_with_first(b, &mut first, &entry.extensions);
	b.push_raw("}");
}

fn write_operation(b: &mut JsonBuilder, op: &OperationSpec) {
	b.push_raw("{");
	let mut first = true;
	let sep = |builder: &mut JsonBuilder, f: &mut bool| {
		if !*f {
			builder.push_raw(",");
		}
		*f = false;
	};
	if !op.tags.is_empty() {
		sep(b, &mut first);
		b.push_raw("\"tags\":[");
		for (ti, t) in op.tags.iter().enumerate() {
			if ti > 0 {
				b.push_raw(",");
			}
			b.push_json_str(&t.value());
		}
		b.push_raw("]");
	}
	push_opt_str_field(b, &mut first, "summary", op.summary.as_ref());
	push_opt_str_field(b, &mut first, "description", op.description.as_ref());
	if let Some(ref ext) = op.external_docs {
		sep(b, &mut first);
		b.push_raw("\"externalDocs\":");
		ext.write_into(b);
	}
	push_opt_str_field(b, &mut first, "operationId", op.operation_id.as_ref());
	if op.deprecated {
		sep(b, &mut first);
		b.push_raw("\"deprecated\":true");
	}
	if !op.servers.is_empty() {
		sep(b, &mut first);
		b.push_raw("\"servers\":[");
		for (i, s) in op.servers.iter().enumerate() {
			if i > 0 {
				b.push_raw(",");
			}
			s.write_into(b);
		}
		b.push_raw("]");
	}
	if let Some(ref reqs) = op.security {
		sep(b, &mut first);
		b.push_raw("\"security\":[");
		for (i, r) in reqs.iter().enumerate() {
			if i > 0 {
				b.push_raw(",");
			}
			r.write_into(b);
		}
		b.push_raw("]");
	}
	if !op.params.is_empty() {
		sep(b, &mut first);
		write_params_array(b, &op.params);
	}
	if let Some(ref rb) = op.request_body {
		sep(b, &mut first);
		b.push_raw("\"requestBody\":");
		write_request_body(b, rb);
	}
	sep(b, &mut first);
	b.push_raw("\"responses\":{");
	if op.responses.is_empty() {
		b.push_raw("\"200\":{\"description\":\"OK\"}");
	} else {
		for (ri, (status, resp)) in op.responses.iter().enumerate() {
			if ri > 0 {
				b.push_raw(",");
			}
			b.push_json_str(&status.as_key());
			b.push_raw(":");
			write_response(b, resp);
		}
	}
	b.push_raw("}");
	if !op.callbacks.is_empty() {
		sep(b, &mut first);
		b.push_raw("\"callbacks\":{");
		for (ci, (k, cb)) in op.callbacks.iter().enumerate() {
			if ci > 0 {
				b.push_raw(",");
			}
			b.push_json_str(&k.value());
			b.push_raw(":");
			write_callback(b, cb);
		}
		b.push_raw("}");
	}
	write_ext_with_first(b, &mut first, &op.extensions);
	b.push_raw("}");
}

fn write_params_array(b: &mut JsonBuilder, params: &[ParamSpec]) {
	b.push_raw("\"parameters\":[");
	for (i, p) in params.iter().enumerate() {
		if i > 0 {
			b.push_raw(",");
		}
		write_param(b, p);
	}
	b.push_raw("]");
}

fn write_param(b: &mut JsonBuilder, param: &ParamSpec) {
	match param {
		ParamSpec::Ref(name) => write_component_ref(b, "parameters", &name.value()),
		ParamSpec::Inline {
			location,
			name,
			schema,
			required,
			deprecated,
			allow_empty_value,
			allow_reserved,
			style,
			explode,
			description,
			example,
			examples,
			extensions,
		} => {
			b.push_raw("{\"name\":");
			b.push_json_str(&name.value());
			b.push_raw(",\"in\":");
			b.push_json_str(location.as_str());
			b.push_raw(",\"required\":");
			b.push_raw(if *required { "true" } else { "false" });
			let mut first = false;
			push_opt_str_field(b, &mut first, "description", description.as_ref());
			push_opt_bool_field(b, &mut first, "deprecated", *deprecated);
			push_opt_bool_field(b, &mut first, "allowEmptyValue", *allow_empty_value);
			push_opt_str_field(b, &mut first, "style", style.as_ref());
			push_opt_bool_field(b, &mut first, "explode", *explode);
			push_opt_bool_field(b, &mut first, "allowReserved", *allow_reserved);
			b.push_raw(",\"schema\":");
			schema.write_into(b);
			if let Some(ex) = example {
				b.push_raw(",\"example\":");
				ex.write_into(b);
			}
			if !examples.is_empty() {
				b.push_raw(",");
				write_examples_map(b, examples);
			}
			extensions.write_fields_into(b);
			b.push_raw("}");
		}
	}
}

fn write_request_body(b: &mut JsonBuilder, rb: &RequestBodySpec) {
	match rb {
		RequestBodySpec::Ref(name) => write_component_ref(b, "requestBodies", &name.value()),
		RequestBodySpec::Inline {
			required,
			description,
			content,
			extensions,
		} => {
			b.push_raw("{\"required\":");
			b.push_raw(if *required { "true" } else { "false" });
			if let Some(d) = description {
				b.push_raw(",\"description\":");
				b.push_json_str(&d.value());
			}
			write_content_map(b, content);
			extensions.write_fields_into(b);
			b.push_raw("}");
		}
	}
}

fn write_response(b: &mut JsonBuilder, resp: &ResponseSpec) {
	match resp {
		ResponseSpec::Ref(name) => write_component_ref(b, "responses", &name.value()),
		ResponseSpec::Inline {
			description,
			headers,
			content,
			links,
			extensions,
		} => {
			b.push_raw("{\"description\":");
			b.push_json_str(&description.value());
			if !headers.is_empty() {
				write_headers_map(b, headers);
			}
			if !content.is_empty() {
				write_content_map(b, content);
			}
			if !links.is_empty() {
				b.push_raw(",\"links\":{");
				for (i, (k, l)) in links.iter().enumerate() {
					if i > 0 {
						b.push_raw(",");
					}
					b.push_json_str(&k.value());
					b.push_raw(":");
					l.write_into(b);
				}
				b.push_raw("}");
			}
			extensions.write_fields_into(b);
			b.push_raw("}");
		}
	}
}

fn write_content_map(b: &mut JsonBuilder, content: &[(LitStr, MediaTypeSpec)]) {
	b.push_raw(",\"content\":{");
	for (i, (ct, media)) in content.iter().enumerate() {
		if i > 0 {
			b.push_raw(",");
		}
		b.push_json_str(&ct.value());
		b.push_raw(":");
		media.write_into(b);
	}
	b.push_raw("}");
}

fn write_headers_map(b: &mut JsonBuilder, headers: &[(LitStr, HeaderSpec)]) {
	b.push_raw(",\"headers\":{");
	for (i, (k, h)) in headers.iter().enumerate() {
		if i > 0 {
			b.push_raw(",");
		}
		b.push_json_str(&k.value());
		b.push_raw(":");
		h.write_into(b);
	}
	b.push_raw("}");
}

fn write_callback(b: &mut JsonBuilder, cb: &CallbackSpec) {
	match cb {
		CallbackSpec::Ref(name) => write_component_ref(b, "callbacks", &name.value()),
		CallbackSpec::Inline(entries) => {
			b.push_raw("{");
			for (i, (expr, path_item)) in entries.iter().enumerate() {
				if i > 0 {
					b.push_raw(",");
				}
				b.push_json_str(&expr.value());
				b.push_raw(":");
				write_path_item(b, path_item);
			}
			b.push_raw("}");
		}
	}
}

fn write_components(b: &mut JsonBuilder, spec: &SpecBody, rust_schemas: &BTreeMap<String, Path>) {
	b.push_raw(",\"components\":{");
	let mut first = true;
	let sep = |builder: &mut JsonBuilder, f: &mut bool| {
		if !*f {
			builder.push_raw(",");
		}
		*f = false;
	};

	if !rust_schemas.is_empty() || !spec.components.schemas.is_empty() {
		sep(b, &mut first);
		b.push_raw("\"schemas\":{");
		let mut sfirst = true;
		for path in rust_schemas.values() {
			if !sfirst {
				b.push_raw(",");
			}
			sfirst = false;
			b.push_raw("\"");
			b.push_expr(quote! {
				<#path as ::sdk_firmware::net::http::openapi::OpenApiSchema>::SCHEMA_NAME
			});
			b.push_raw("\":");
			b.push_expr(quote! {
				<#path as ::sdk_firmware::net::http::openapi::OpenApiSchema>::SCHEMA_JSON
			});
		}
		for (name, schema) in &spec.components.schemas {
			if !sfirst {
				b.push_raw(",");
			}
			sfirst = false;
			b.push_json_str(&name.value());
			b.push_raw(":");
			schema.write_into(b);
		}
		b.push_raw("}");
	}

	if !spec.security_schemes.is_empty() || !spec.components.security_schemes.is_empty() {
		sep(b, &mut first);
		b.push_raw("\"securitySchemes\":{");
		let mut sc_first = true;
		for (k, v) in spec
			.security_schemes
			.iter()
			.chain(spec.components.security_schemes.iter())
		{
			if !sc_first {
				b.push_raw(",");
			}
			sc_first = false;
			b.push_json_str(&k.value());
			b.push_raw(":");
			v.write_into(b);
		}
		b.push_raw("}");
	}

	if !spec.components.parameters.is_empty() {
		sep(b, &mut first);
		b.push_raw("\"parameters\":{");
		for (i, (k, p)) in spec.components.parameters.iter().enumerate() {
			if i > 0 {
				b.push_raw(",");
			}
			b.push_json_str(&k.value());
			b.push_raw(":");
			write_param(b, p);
		}
		b.push_raw("}");
	}

	if !spec.components.responses.is_empty() {
		sep(b, &mut first);
		b.push_raw("\"responses\":{");
		for (i, (k, r)) in spec.components.responses.iter().enumerate() {
			if i > 0 {
				b.push_raw(",");
			}
			b.push_json_str(&k.value());
			b.push_raw(":");
			write_response(b, r);
		}
		b.push_raw("}");
	}

	if !spec.components.request_bodies.is_empty() {
		sep(b, &mut first);
		b.push_raw("\"requestBodies\":{");
		for (i, (k, rb)) in spec.components.request_bodies.iter().enumerate() {
			if i > 0 {
				b.push_raw(",");
			}
			b.push_json_str(&k.value());
			b.push_raw(":");
			write_request_body(b, rb);
		}
		b.push_raw("}");
	}

	if !spec.components.headers.is_empty() {
		sep(b, &mut first);
		b.push_raw("\"headers\":{");
		for (i, (k, h)) in spec.components.headers.iter().enumerate() {
			if i > 0 {
				b.push_raw(",");
			}
			b.push_json_str(&k.value());
			b.push_raw(":");
			h.write_into(b);
		}
		b.push_raw("}");
	}

	if !spec.components.examples.is_empty() {
		sep(b, &mut first);
		write_examples_map(b, &spec.components.examples);
	}

	if !spec.components.links.is_empty() {
		sep(b, &mut first);
		b.push_raw("\"links\":{");
		for (i, (k, l)) in spec.components.links.iter().enumerate() {
			if i > 0 {
				b.push_raw(",");
			}
			b.push_json_str(&k.value());
			b.push_raw(":");
			l.write_into(b);
		}
		b.push_raw("}");
	}

	if !spec.components.callbacks.is_empty() {
		sep(b, &mut first);
		b.push_raw("\"callbacks\":{");
		for (i, (k, cb)) in spec.components.callbacks.iter().enumerate() {
			if i > 0 {
				b.push_raw(",");
			}
			b.push_json_str(&k.value());
			b.push_raw(":");
			write_callback(b, cb);
		}
		b.push_raw("}");
	}

	write_ext_with_first(b, &mut first, &spec.components.extensions);
	b.push_raw("}");
}

/// Emits a `const`-evaluable `OpenApiDoc` expression.
pub fn emit_openapi_doc_expr(spec: &SpecBody) -> TokenStream2 {
	let spec_bytes = emit_openapi_json(spec);
	let spec_path = &spec.spec_path;
	let docs_path = &spec.docs_path;
	quote! {
		::sdk_firmware::net::http::openapi::OpenApiDoc::new_static(
			#spec_bytes,
			#spec_path,
			#docs_path,
		)
	}
}

/// Testable `proc_macro2` expansion entry point for `openapi!`.
#[cfg(test)]
pub fn expand_openapi_tokens(input: TokenStream2) -> syn::Result<TokenStream2> {
	let parsed: OpenApiInput = syn::parse2(input)?;
	let vis = parsed.vis;
	let name = parsed.name;
	let doc_expr = emit_openapi_doc_expr(&parsed.spec);
	Ok(if parsed.is_static {
		quote! {
			#vis static #name: ::sdk_firmware::net::http::openapi::OpenApiDoc = #doc_expr;
		}
	} else {
		quote! {
			#vis const #name: ::sdk_firmware::net::http::openapi::OpenApiDoc = #doc_expr;
		}
	})
}

pub fn expand_openapi(input: TokenStream) -> TokenStream {
	let parsed = parse_macro_input!(input as OpenApiInput);
	let vis = parsed.vis;
	let name = parsed.name;
	let doc_expr = emit_openapi_doc_expr(&parsed.spec);
	let expanded = if parsed.is_static {
		quote! {
			#vis static #name: ::sdk_firmware::net::http::openapi::OpenApiDoc = #doc_expr;
		}
	} else {
		quote! {
			#vis const #name: ::sdk_firmware::net::http::openapi::OpenApiDoc = #doc_expr;
		}
	};
	expanded.into()
}
