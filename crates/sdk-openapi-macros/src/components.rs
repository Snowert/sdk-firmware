//! OpenAPI 3.0.3 metadata, servers, security schemes, headers, examples,
//! media types, encodings, links, and reusable `components` AST/emitters.

use proc_macro2::Span;
use syn::ext::IdentExt as _;
use syn::parse::{Parse, ParseStream};
use syn::{Ident, LitBool, LitStr, Path, Token, braced, bracketed, parenthesized};

use crate::json::{Extensions, JsonBuilder, JsonValueLit};
use crate::schema::{SchemaExpr, SchemaRefs};
use crate::spec::{ParamSpec, RequestBodySpec, ResponseSpec};

/// OpenAPI Contact Object.
pub struct ContactSpec {
	pub name: Option<LitStr>,
	pub url: Option<LitStr>,
	pub email: Option<LitStr>,
	pub extensions: Extensions,
}

impl ContactSpec {
	pub fn parse_braced(input: ParseStream<'_>) -> syn::Result<Self> {
		let inner;
		braced!(inner in input);
		let mut name = None;
		let mut url = None;
		let mut email = None;
		let mut extensions = Extensions::default();
		while !inner.is_empty() {
			let key: Ident = Ident::parse_any(&inner)?;
			inner.parse::<Token![:]>()?;
			match key.to_string().as_str() {
				"name" => name = Some(inner.parse()?),
				"url" => url = Some(inner.parse()?),
				"email" => email = Some(inner.parse()?),
				"extensions" => extensions = Extensions::parse_braced(&inner)?,
				other => {
					return Err(syn::Error::new(
						key.span(),
						format!("unknown contact field `{other}`"),
					));
				}
			}
			let _ = inner.parse::<Option<Token![,]>>()?;
		}
		Ok(Self {
			name,
			url,
			email,
			extensions,
		})
	}

	pub fn write_into(&self, b: &mut JsonBuilder) {
		b.push_raw("{");
		let mut first = true;
		push_opt_str_field(b, &mut first, "name", self.name.as_ref());
		push_opt_str_field(b, &mut first, "url", self.url.as_ref());
		push_opt_str_field(b, &mut first, "email", self.email.as_ref());
		write_ext_with_first(b, &mut first, &self.extensions);
		b.push_raw("}");
	}
}

/// OpenAPI License Object (`name` required).
pub struct LicenseSpec {
	pub name: LitStr,
	pub url: Option<LitStr>,
	pub extensions: Extensions,
}

impl LicenseSpec {
	pub fn parse_braced(input: ParseStream<'_>) -> syn::Result<Self> {
		let inner;
		braced!(inner in input);
		let mut name = None;
		let mut url = None;
		let mut extensions = Extensions::default();
		while !inner.is_empty() {
			let key: Ident = Ident::parse_any(&inner)?;
			inner.parse::<Token![:]>()?;
			match key.to_string().as_str() {
				"name" => name = Some(inner.parse()?),
				"url" => url = Some(inner.parse()?),
				"extensions" => extensions = Extensions::parse_braced(&inner)?,
				other => {
					return Err(syn::Error::new(
						key.span(),
						format!("unknown license field `{other}`"),
					));
				}
			}
			let _ = inner.parse::<Option<Token![,]>>()?;
		}
		let name = name.ok_or_else(|| {
			syn::Error::new(Span::call_site(), "license requires `name: \"...\"`")
		})?;
		Ok(Self {
			name,
			url,
			extensions,
		})
	}

	pub fn write_into(&self, b: &mut JsonBuilder) {
		b.push_raw("{\"name\":");
		b.push_json_str(&self.name.value());
		if let Some(ref url) = self.url {
			b.push_raw(",\"url\":");
			b.push_json_str(&url.value());
		}
		self.extensions.write_fields_into(b);
		b.push_raw("}");
	}
}

/// OpenAPI External Documentation Object (`url` required).
pub struct ExternalDocsSpec {
	pub url: LitStr,
	pub description: Option<LitStr>,
	pub extensions: Extensions,
}

impl ExternalDocsSpec {
	pub fn parse_braced(input: ParseStream<'_>) -> syn::Result<Self> {
		let inner;
		braced!(inner in input);
		let mut url = None;
		let mut description = None;
		let mut extensions = Extensions::default();
		while !inner.is_empty() {
			let key: Ident = Ident::parse_any(&inner)?;
			inner.parse::<Token![:]>()?;
			match key.to_string().as_str() {
				"url" => url = Some(inner.parse()?),
				"description" => description = Some(inner.parse()?),
				"extensions" => extensions = Extensions::parse_braced(&inner)?,
				other => {
					return Err(syn::Error::new(
						key.span(),
						format!("unknown external_docs field `{other}`"),
					));
				}
			}
			let _ = inner.parse::<Option<Token![,]>>()?;
		}
		let url = url.ok_or_else(|| {
			syn::Error::new(Span::call_site(), "external_docs requires `url: \"...\"`")
		})?;
		Ok(Self {
			url,
			description,
			extensions,
		})
	}

	pub fn write_into(&self, b: &mut JsonBuilder) {
		b.push_raw("{\"url\":");
		b.push_json_str(&self.url.value());
		if let Some(ref desc) = self.description {
			b.push_raw(",\"description\":");
			b.push_json_str(&desc.value());
		}
		self.extensions.write_fields_into(b);
		b.push_raw("}");
	}
}

/// OpenAPI Tag Object (supports `("name")`, `("name", "desc")`, and `{ ... }`).
pub struct TagSpec {
	pub name: LitStr,
	pub description: Option<LitStr>,
	pub external_docs: Option<ExternalDocsSpec>,
	pub extensions: Extensions,
}

impl Parse for TagSpec {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		if input.peek(syn::token::Paren) {
			let pair;
			parenthesized!(pair in input);
			let name: LitStr = pair.parse()?;
			let description = if pair.peek(Token![,]) {
				pair.parse::<Token![,]>()?;
				if pair.is_empty() {
					None
				} else {
					let d: LitStr = pair.parse()?;
					let _ = pair.parse::<Option<Token![,]>>()?;
					Some(d)
				}
			} else {
				None
			};
			return Ok(Self {
				name,
				description,
				external_docs: None,
				extensions: Extensions::default(),
			});
		}
		let inner;
		braced!(inner in input);
		let mut name = None;
		let mut description = None;
		let mut external_docs = None;
		let mut extensions = Extensions::default();
		while !inner.is_empty() {
			let key: Ident = Ident::parse_any(&inner)?;
			inner.parse::<Token![:]>()?;
			match key.to_string().as_str() {
				"name" => name = Some(inner.parse()?),
				"description" => description = Some(inner.parse()?),
				"external_docs" => external_docs = Some(ExternalDocsSpec::parse_braced(&inner)?),
				"extensions" => extensions = Extensions::parse_braced(&inner)?,
				other => {
					return Err(syn::Error::new(
						key.span(),
						format!("unknown tag field `{other}`"),
					));
				}
			}
			let _ = inner.parse::<Option<Token![,]>>()?;
		}
		let name =
			name.ok_or_else(|| syn::Error::new(Span::call_site(), "tag requires `name: \"...\"`"))?;
		Ok(Self {
			name,
			description,
			external_docs,
			extensions,
		})
	}
}

impl TagSpec {
	pub fn write_into(&self, b: &mut JsonBuilder) {
		b.push_raw("{\"name\":");
		b.push_json_str(&self.name.value());
		if let Some(ref desc) = self.description {
			b.push_raw(",\"description\":");
			b.push_json_str(&desc.value());
		}
		if let Some(ref ext) = self.external_docs {
			b.push_raw(",\"externalDocs\":");
			ext.write_into(b);
		}
		self.extensions.write_fields_into(b);
		b.push_raw("}");
	}
}

/// OpenAPI Server Variable Object.
pub struct ServerVarSpec {
	pub default: LitStr,
	pub enum_values: Vec<LitStr>,
	pub description: Option<LitStr>,
	pub extensions: Extensions,
}

impl ServerVarSpec {
	fn parse_braced(input: ParseStream<'_>) -> syn::Result<Self> {
		let inner;
		braced!(inner in input);
		let mut default = None;
		let mut enum_values = Vec::new();
		let mut description = None;
		let mut extensions = Extensions::default();
		while !inner.is_empty() {
			let key: Ident = Ident::parse_any(&inner)?;
			inner.parse::<Token![:]>()?;
			match key.to_string().as_str() {
				"default" => default = Some(inner.parse()?),
				"description" => description = Some(inner.parse()?),
				"enum" => {
					let list;
					bracketed!(list in inner);
					while !list.is_empty() {
						enum_values.push(list.parse::<LitStr>()?);
						if list.peek(Token![,]) {
							list.parse::<Token![,]>()?;
						} else {
							break;
						}
					}
				}
				"extensions" => extensions = Extensions::parse_braced(&inner)?,
				other => {
					return Err(syn::Error::new(
						key.span(),
						format!("unknown server variable field `{other}`"),
					));
				}
			}
			let _ = inner.parse::<Option<Token![,]>>()?;
		}
		let default = default.ok_or_else(|| {
			syn::Error::new(
				Span::call_site(),
				"server variable requires `default: \"...\"`",
			)
		})?;
		Ok(Self {
			default,
			enum_values,
			description,
			extensions,
		})
	}

	fn write_into(&self, b: &mut JsonBuilder) {
		b.push_raw("{\"default\":");
		b.push_json_str(&self.default.value());
		if !self.enum_values.is_empty() {
			b.push_raw(",\"enum\":[");
			for (i, v) in self.enum_values.iter().enumerate() {
				if i > 0 {
					b.push_raw(",");
				}
				b.push_json_str(&v.value());
			}
			b.push_raw("]");
		}
		if let Some(ref desc) = self.description {
			b.push_raw(",\"description\":");
			b.push_json_str(&desc.value());
		}
		self.extensions.write_fields_into(b);
		b.push_raw("}");
	}
}

/// OpenAPI Server Object (supports `"https://..."` shorthand or `{ ... }`).
pub struct ServerSpec {
	pub url: LitStr,
	pub description: Option<LitStr>,
	pub variables: Vec<(LitStr, ServerVarSpec)>,
	pub extensions: Extensions,
}

impl Parse for ServerSpec {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		if input.peek(LitStr) {
			return Ok(Self {
				url: input.parse()?,
				description: None,
				variables: Vec::new(),
				extensions: Extensions::default(),
			});
		}
		let inner;
		braced!(inner in input);
		let mut url = None;
		let mut description = None;
		let mut variables = Vec::new();
		let mut extensions = Extensions::default();
		while !inner.is_empty() {
			let key: Ident = Ident::parse_any(&inner)?;
			inner.parse::<Token![:]>()?;
			match key.to_string().as_str() {
				"url" => url = Some(inner.parse()?),
				"description" => description = Some(inner.parse()?),
				"variables" => {
					let vars;
					braced!(vars in inner);
					while !vars.is_empty() {
						let name: LitStr = vars.parse()?;
						vars.parse::<Token![:]>()?;
						variables.push((name, ServerVarSpec::parse_braced(&vars)?));
						let _ = vars.parse::<Option<Token![,]>>()?;
					}
				}
				"extensions" => extensions = Extensions::parse_braced(&inner)?,
				other => {
					return Err(syn::Error::new(
						key.span(),
						format!("unknown server field `{other}`"),
					));
				}
			}
			let _ = inner.parse::<Option<Token![,]>>()?;
		}
		let url = url
			.ok_or_else(|| syn::Error::new(Span::call_site(), "server requires `url: \"...\"`"))?;
		Ok(Self {
			url,
			description,
			variables,
			extensions,
		})
	}
}

impl ServerSpec {
	pub fn write_into(&self, b: &mut JsonBuilder) {
		b.push_raw("{\"url\":");
		b.push_json_str(&self.url.value());
		if let Some(ref desc) = self.description {
			b.push_raw(",\"description\":");
			b.push_json_str(&desc.value());
		}
		if !self.variables.is_empty() {
			b.push_raw(",\"variables\":{");
			for (i, (k, v)) in self.variables.iter().enumerate() {
				if i > 0 {
					b.push_raw(",");
				}
				b.push_json_str(&k.value());
				b.push_raw(":");
				v.write_into(b);
			}
			b.push_raw("}");
		}
		self.extensions.write_fields_into(b);
		b.push_raw("}");
	}
}

pub fn parse_server_list(input: ParseStream<'_>) -> syn::Result<Vec<ServerSpec>> {
	let content;
	bracketed!(content in input);
	let mut servers = Vec::new();
	while !content.is_empty() {
		servers.push(ServerSpec::parse(&content)?);
		if content.peek(Token![,]) {
			content.parse::<Token![,]>()?;
		} else {
			break;
		}
	}
	Ok(servers)
}

/// OAuth2 flow specification.
pub struct OAuthFlowSpec {
	pub kind: &'static str,
	pub authorization_url: Option<LitStr>,
	pub token_url: Option<LitStr>,
	pub refresh_url: Option<LitStr>,
	pub scopes: Vec<(LitStr, LitStr)>,
	pub extensions: Extensions,
}

impl OAuthFlowSpec {
	fn parse_named(kind: &'static str, input: ParseStream<'_>) -> syn::Result<Self> {
		let inner;
		braced!(inner in input);
		let mut authorization_url = None;
		let mut token_url = None;
		let mut refresh_url = None;
		let mut scopes = Vec::new();
		let mut extensions = Extensions::default();
		while !inner.is_empty() {
			let key: Ident = Ident::parse_any(&inner)?;
			inner.parse::<Token![:]>()?;
			match key.to_string().as_str() {
				"authorization_url" => authorization_url = Some(inner.parse()?),
				"token_url" => token_url = Some(inner.parse()?),
				"refresh_url" => refresh_url = Some(inner.parse()?),
				"scopes" => {
					let sc;
					braced!(sc in inner);
					while !sc.is_empty() {
						let k: LitStr = sc.parse()?;
						sc.parse::<Token![:]>()?;
						let v: LitStr = sc.parse()?;
						scopes.push((k, v));
						let _ = sc.parse::<Option<Token![,]>>()?;
					}
				}
				"extensions" => extensions = Extensions::parse_braced(&inner)?,
				other => {
					return Err(syn::Error::new(
						key.span(),
						format!("unknown oauth2 flow field `{other}`"),
					));
				}
			}
			let _ = inner.parse::<Option<Token![,]>>()?;
		}
		if matches!(kind, "implicit" | "authorizationCode") && authorization_url.is_none() {
			return Err(syn::Error::new(
				Span::call_site(),
				format!("oauth2 `{kind}` flow requires `authorization_url`"),
			));
		}
		if matches!(kind, "password" | "clientCredentials" | "authorizationCode")
			&& token_url.is_none()
		{
			return Err(syn::Error::new(
				Span::call_site(),
				format!("oauth2 `{kind}` flow requires `token_url`"),
			));
		}
		Ok(Self {
			kind,
			authorization_url,
			token_url,
			refresh_url,
			scopes,
			extensions,
		})
	}

	fn write_into(&self, b: &mut JsonBuilder) {
		b.push_json_str(self.kind);
		b.push_raw(":{");
		let mut first = true;
		push_opt_str_field(
			b,
			&mut first,
			"authorizationUrl",
			self.authorization_url.as_ref(),
		);
		push_opt_str_field(b, &mut first, "tokenUrl", self.token_url.as_ref());
		push_opt_str_field(b, &mut first, "refreshUrl", self.refresh_url.as_ref());
		if !first {
			b.push_raw(",");
		}
		b.push_raw("\"scopes\":{");
		for (i, (k, v)) in self.scopes.iter().enumerate() {
			if i > 0 {
				b.push_raw(",");
			}
			b.push_json_str(&k.value());
			b.push_raw(":");
			b.push_json_str(&v.value());
		}
		b.push_raw("}");
		self.extensions.write_fields_into(b);
		b.push_raw("}");
	}
}

/// OpenAPI 3.0.3 Security Scheme Object.
pub enum SecuritySchemeSpec {
	Http {
		scheme: LitStr,
		bearer_format: Option<LitStr>,
		description: Option<LitStr>,
		extensions: Extensions,
	},
	ApiKey {
		name: LitStr,
		location: &'static str,
		description: Option<LitStr>,
		extensions: Extensions,
	},
	OAuth2 {
		description: Option<LitStr>,
		flows: Vec<OAuthFlowSpec>,
		extensions: Extensions,
	},
	OpenIdConnect {
		url: LitStr,
		description: Option<LitStr>,
		extensions: Extensions,
	},
}

impl Parse for SecuritySchemeSpec {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		let kind: Ident = input.parse()?;
		let inner;
		braced!(inner in input);
		match kind.to_string().as_str() {
			"http" => {
				let mut scheme = None;
				let mut bearer_format = None;
				let mut description = None;
				let mut extensions = Extensions::default();
				while !inner.is_empty() {
					let k: Ident = Ident::parse_any(&inner)?;
					inner.parse::<Token![:]>()?;
					match k.to_string().as_str() {
						"scheme" => scheme = Some(inner.parse()?),
						"bearer_format" => bearer_format = Some(inner.parse()?),
						"description" => description = Some(inner.parse()?),
						"extensions" => extensions = Extensions::parse_braced(&inner)?,
						other => {
							return Err(syn::Error::new(
								k.span(),
								format!("unknown http security scheme field `{other}`"),
							));
						}
					}
					let _ = inner.parse::<Option<Token![,]>>()?;
				}
				let scheme = scheme.ok_or_else(|| {
					syn::Error::new(kind.span(), "http security scheme requires `scheme`")
				})?;
				Ok(Self::Http {
					scheme,
					bearer_format,
					description,
					extensions,
				})
			}
			"api_key" => {
				let mut name = None;
				let mut location = None;
				let mut description = None;
				let mut extensions = Extensions::default();
				while !inner.is_empty() {
					let k: Ident = Ident::parse_any(&inner)?;
					inner.parse::<Token![:]>()?;
					match k.to_string().as_str() {
						"name" => name = Some(inner.parse()?),
						"in" => {
							let loc: Ident = inner.parse()?;
							location = Some(match loc.to_string().as_str() {
								"header" => "header",
								"query" => "query",
								"cookie" => "cookie",
								other => {
									return Err(syn::Error::new(
										loc.span(),
										format!(
											"api_key `in` must be header, query, or cookie (got `{other}`)"
										),
									));
								}
							});
						}
						"description" => description = Some(inner.parse()?),
						"extensions" => extensions = Extensions::parse_braced(&inner)?,
						other => {
							return Err(syn::Error::new(
								k.span(),
								format!("unknown api_key security scheme field `{other}`"),
							));
						}
					}
					let _ = inner.parse::<Option<Token![,]>>()?;
				}
				let name = name.ok_or_else(|| {
					syn::Error::new(kind.span(), "api_key security scheme requires `name`")
				})?;
				let location = location.ok_or_else(|| {
					syn::Error::new(kind.span(), "api_key security scheme requires `in`")
				})?;
				Ok(Self::ApiKey {
					name,
					location,
					description,
					extensions,
				})
			}
			"oauth2" => {
				let mut description = None;
				let mut flows = Vec::new();
				let mut extensions = Extensions::default();
				while !inner.is_empty() {
					let k: Ident = Ident::parse_any(&inner)?;
					inner.parse::<Token![:]>()?;
					match k.to_string().as_str() {
						"description" => description = Some(inner.parse()?),
						"flows" => {
							let fc;
							braced!(fc in inner);
							while !fc.is_empty() {
								let fk: Ident = fc.parse()?;
								fc.parse::<Token![:]>()?;
								let flow_name = match fk.to_string().as_str() {
									"implicit" => "implicit",
									"password" => "password",
									"client_credentials" => "clientCredentials",
									"authorization_code" => "authorizationCode",
									other => {
										return Err(syn::Error::new(
											fk.span(),
											format!("unknown oauth2 flow `{other}`"),
										));
									}
								};
								flows.push(OAuthFlowSpec::parse_named(flow_name, &fc)?);
								let _ = fc.parse::<Option<Token![,]>>()?;
							}
						}
						"extensions" => extensions = Extensions::parse_braced(&inner)?,
						other => {
							return Err(syn::Error::new(
								k.span(),
								format!("unknown oauth2 security scheme field `{other}`"),
							));
						}
					}
					let _ = inner.parse::<Option<Token![,]>>()?;
				}
				if flows.is_empty() {
					return Err(syn::Error::new(
						kind.span(),
						"oauth2 security scheme requires at least one flow in `flows`",
					));
				}
				Ok(Self::OAuth2 {
					description,
					flows,
					extensions,
				})
			}
			"open_id_connect" => {
				let mut url = None;
				let mut description = None;
				let mut extensions = Extensions::default();
				while !inner.is_empty() {
					let k: Ident = Ident::parse_any(&inner)?;
					inner.parse::<Token![:]>()?;
					match k.to_string().as_str() {
						"url" => url = Some(inner.parse()?),
						"description" => description = Some(inner.parse()?),
						"extensions" => extensions = Extensions::parse_braced(&inner)?,
						other => {
							return Err(syn::Error::new(
								k.span(),
								format!("unknown open_id_connect security scheme field `{other}`"),
							));
						}
					}
					let _ = inner.parse::<Option<Token![,]>>()?;
				}
				let url = url.ok_or_else(|| {
					syn::Error::new(kind.span(), "open_id_connect scheme requires `url`")
				})?;
				Ok(Self::OpenIdConnect {
					url,
					description,
					extensions,
				})
			}
			other => Err(syn::Error::new(
				kind.span(),
				format!(
					"unknown security scheme type `{other}`; expected http, api_key, oauth2, or open_id_connect"
				),
			)),
		}
	}
}

impl SecuritySchemeSpec {
	pub fn write_into(&self, b: &mut JsonBuilder) {
		match self {
			Self::Http {
				scheme,
				bearer_format,
				description,
				extensions,
			} => {
				b.push_raw("{\"type\":\"http\",\"scheme\":");
				b.push_json_str(&scheme.value());
				if let Some(bf) = bearer_format {
					b.push_raw(",\"bearerFormat\":");
					b.push_json_str(&bf.value());
				}
				if let Some(d) = description {
					b.push_raw(",\"description\":");
					b.push_json_str(&d.value());
				}
				extensions.write_fields_into(b);
				b.push_raw("}");
			}
			Self::ApiKey {
				name,
				location,
				description,
				extensions,
			} => {
				b.push_raw("{\"type\":\"apiKey\",\"name\":");
				b.push_json_str(&name.value());
				b.push_raw(",\"in\":");
				b.push_json_str(location);
				if let Some(d) = description {
					b.push_raw(",\"description\":");
					b.push_json_str(&d.value());
				}
				extensions.write_fields_into(b);
				b.push_raw("}");
			}
			Self::OAuth2 {
				description,
				flows,
				extensions,
			} => {
				b.push_raw("{\"type\":\"oauth2\"");
				if let Some(d) = description {
					b.push_raw(",\"description\":");
					b.push_json_str(&d.value());
				}
				b.push_raw(",\"flows\":{");
				for (i, flow) in flows.iter().enumerate() {
					if i > 0 {
						b.push_raw(",");
					}
					flow.write_into(b);
				}
				b.push_raw("}");
				extensions.write_fields_into(b);
				b.push_raw("}");
			}
			Self::OpenIdConnect {
				url,
				description,
				extensions,
			} => {
				b.push_raw("{\"type\":\"openIdConnect\",\"openIdConnectUrl\":");
				b.push_json_str(&url.value());
				if let Some(d) = description {
					b.push_raw(",\"description\":");
					b.push_json_str(&d.value());
				}
				extensions.write_fields_into(b);
				b.push_raw("}");
			}
		}
	}
}

/// OpenAPI Security Requirement Object (list of `(scheme_name, scopes)`).
pub struct SecurityReq(pub Vec<(LitStr, Vec<LitStr>)>);

impl Parse for SecurityReq {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		if input.peek(LitStr) {
			return Ok(Self(vec![(input.parse()?, Vec::new())]));
		}
		let inner;
		braced!(inner in input);
		let mut items = Vec::new();
		while !inner.is_empty() {
			let name: LitStr = inner.parse()?;
			inner.parse::<Token![:]>()?;
			let sc;
			bracketed!(sc in inner);
			let mut scopes = Vec::new();
			while !sc.is_empty() {
				scopes.push(sc.parse::<LitStr>()?);
				if sc.peek(Token![,]) {
					sc.parse::<Token![,]>()?;
				} else {
					break;
				}
			}
			items.push((name, scopes));
			let _ = inner.parse::<Option<Token![,]>>()?;
		}
		Ok(Self(items))
	}
}

impl SecurityReq {
	pub fn write_into(&self, b: &mut JsonBuilder) {
		b.push_raw("{");
		for (i, (name, scopes)) in self.0.iter().enumerate() {
			if i > 0 {
				b.push_raw(",");
			}
			b.push_json_str(&name.value());
			b.push_raw(":[");
			for (j, scope) in scopes.iter().enumerate() {
				if j > 0 {
					b.push_raw(",");
				}
				b.push_json_str(&scope.value());
			}
			b.push_raw("]");
		}
		b.push_raw("}");
	}
}

pub fn parse_security_list(input: ParseStream<'_>) -> syn::Result<Vec<SecurityReq>> {
	let content;
	bracketed!(content in input);
	let mut out = Vec::new();
	while !content.is_empty() {
		out.push(SecurityReq::parse(&content)?);
		if content.peek(Token![,]) {
			content.parse::<Token![,]>()?;
		} else {
			break;
		}
	}
	Ok(out)
}

/// OpenAPI Example Object or `$ref`.
pub enum ExampleSpec {
	Ref(LitStr),
	Inline {
		summary: Option<LitStr>,
		description: Option<LitStr>,
		value: Option<JsonValueLit>,
		external_value: Option<LitStr>,
		extensions: Extensions,
	},
}

impl Parse for ExampleSpec {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		if input.peek(Token![ref]) {
			input.parse::<Token![ref]>()?;
			return Ok(Self::Ref(input.parse()?));
		}
		let inner;
		braced!(inner in input);
		let mut summary = None;
		let mut description = None;
		let mut value = None;
		let mut external_value = None;
		let mut extensions = Extensions::default();
		while !inner.is_empty() {
			let k: Ident = Ident::parse_any(&inner)?;
			inner.parse::<Token![:]>()?;
			match k.to_string().as_str() {
				"summary" => summary = Some(inner.parse()?),
				"description" => description = Some(inner.parse()?),
				"value" => value = Some(JsonValueLit::parse(&inner)?),
				"external_value" => external_value = Some(inner.parse()?),
				"extensions" => extensions = Extensions::parse_braced(&inner)?,
				other => {
					return Err(syn::Error::new(
						k.span(),
						format!("unknown example field `{other}`"),
					));
				}
			}
			let _ = inner.parse::<Option<Token![,]>>()?;
		}
		if value.is_some() && external_value.is_some() {
			return Err(syn::Error::new(
				Span::call_site(),
				"example cannot specify both `value` and `external_value`",
			));
		}
		Ok(Self::Inline {
			summary,
			description,
			value,
			external_value,
			extensions,
		})
	}
}

impl ExampleSpec {
	pub fn write_into(&self, b: &mut JsonBuilder) {
		match self {
			Self::Ref(name) => write_component_ref(b, "examples", &name.value()),
			Self::Inline {
				summary,
				description,
				value,
				external_value,
				extensions,
			} => {
				b.push_raw("{");
				let mut first = true;
				push_opt_str_field(b, &mut first, "summary", summary.as_ref());
				push_opt_str_field(b, &mut first, "description", description.as_ref());
				if let Some(v) = value {
					if !first {
						b.push_raw(",");
					}
					first = false;
					b.push_raw("\"value\":");
					v.write_into(b);
				}
				push_opt_str_field(b, &mut first, "externalValue", external_value.as_ref());
				write_ext_with_first(b, &mut first, extensions);
				b.push_raw("}");
			}
		}
	}
}

pub fn parse_examples_map(input: ParseStream<'_>) -> syn::Result<Vec<(LitStr, ExampleSpec)>> {
	let inner;
	braced!(inner in input);
	let mut out = Vec::new();
	while !inner.is_empty() {
		let k: LitStr = inner.parse()?;
		inner.parse::<Token![:]>()?;
		out.push((k, ExampleSpec::parse(&inner)?));
		let _ = inner.parse::<Option<Token![,]>>()?;
	}
	Ok(out)
}

/// OpenAPI Header Object or `$ref`.
pub enum HeaderSpec {
	Ref(LitStr),
	Inline {
		description: Option<LitStr>,
		required: Option<bool>,
		deprecated: Option<bool>,
		allow_empty_value: Option<bool>,
		style: Option<LitStr>,
		explode: Option<bool>,
		schema: Option<SchemaExpr>,
		example: Option<JsonValueLit>,
		examples: Vec<(LitStr, ExampleSpec)>,
		extensions: Extensions,
	},
}

impl Parse for HeaderSpec {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		if input.peek(Token![ref]) {
			input.parse::<Token![ref]>()?;
			return Ok(Self::Ref(input.parse()?));
		}
		if !input.peek(syn::token::Brace) {
			let schema = SchemaExpr::parse(input)?;
			let description = if input.peek(LitStr) {
				Some(input.parse()?)
			} else {
				None
			};
			return Ok(Self::Inline {
				description,
				required: None,
				deprecated: None,
				allow_empty_value: None,
				style: None,
				explode: None,
				schema: Some(schema),
				example: None,
				examples: Vec::new(),
				extensions: Extensions::default(),
			});
		}
		let inner;
		braced!(inner in input);
		let mut description = None;
		let mut required = None;
		let mut deprecated = None;
		let mut allow_empty_value = None;
		let mut style = None;
		let mut explode = None;
		let mut schema = None;
		let mut example = None;
		let mut examples = Vec::new();
		let mut extensions = Extensions::default();
		while !inner.is_empty() {
			let k: Ident = Ident::parse_any(&inner)?;
			inner.parse::<Token![:]>()?;
			match k.to_string().as_str() {
				"description" => description = Some(inner.parse()?),
				"required" => required = Some(inner.parse::<LitBool>()?.value()),
				"deprecated" => deprecated = Some(inner.parse::<LitBool>()?.value()),
				"allow_empty_value" => allow_empty_value = Some(inner.parse::<LitBool>()?.value()),
				"style" => style = Some(inner.parse()?),
				"explode" => explode = Some(inner.parse::<LitBool>()?.value()),
				"schema" => schema = Some(SchemaExpr::parse(&inner)?),
				"example" => example = Some(JsonValueLit::parse(&inner)?),
				"examples" => examples = parse_examples_map(&inner)?,
				"extensions" => extensions = Extensions::parse_braced(&inner)?,
				other => {
					return Err(syn::Error::new(
						k.span(),
						format!("unknown header field `{other}`"),
					));
				}
			}
			let _ = inner.parse::<Option<Token![,]>>()?;
		}
		Ok(Self::Inline {
			description,
			required,
			deprecated,
			allow_empty_value,
			style,
			explode,
			schema,
			example,
			examples,
			extensions,
		})
	}
}

impl HeaderSpec {
	pub fn collect_refs(&self, schema_refs: &mut SchemaRefs, comp_refs: &mut ComponentRefs) {
		match self {
			Self::Ref(name) => comp_refs.headers.push((name.span(), name.value())),
			Self::Inline {
				schema, examples, ..
			} => {
				if let Some(s) = schema {
					s.collect_refs(schema_refs);
				}
				for (_, ex) in examples {
					if let ExampleSpec::Ref(n) = ex {
						comp_refs.examples.push((n.span(), n.value()));
					}
				}
			}
		}
	}

	pub fn write_into(&self, b: &mut JsonBuilder) {
		match self {
			Self::Ref(name) => write_component_ref(b, "headers", &name.value()),
			Self::Inline {
				description,
				required,
				deprecated,
				allow_empty_value,
				style,
				explode,
				schema,
				example,
				examples,
				extensions,
			} => {
				b.push_raw("{");
				let mut first = true;
				push_opt_str_field(b, &mut first, "description", description.as_ref());
				push_opt_bool_field(b, &mut first, "required", *required);
				push_opt_bool_field(b, &mut first, "deprecated", *deprecated);
				push_opt_bool_field(b, &mut first, "allowEmptyValue", *allow_empty_value);
				push_opt_str_field(b, &mut first, "style", style.as_ref());
				push_opt_bool_field(b, &mut first, "explode", *explode);
				if let Some(s) = schema {
					if !first {
						b.push_raw(",");
					}
					first = false;
					b.push_raw("\"schema\":");
					s.write_into(b);
				}
				if let Some(ex) = example {
					if !first {
						b.push_raw(",");
					}
					first = false;
					b.push_raw("\"example\":");
					ex.write_into(b);
				}
				if !examples.is_empty() {
					if !first {
						b.push_raw(",");
					}
					first = false;
					write_examples_map(b, examples);
				}
				write_ext_with_first(b, &mut first, extensions);
				b.push_raw("}");
			}
		}
	}
}

pub fn parse_headers_map(input: ParseStream<'_>) -> syn::Result<Vec<(LitStr, HeaderSpec)>> {
	let inner;
	braced!(inner in input);
	let mut out = Vec::new();
	while !inner.is_empty() {
		let k: LitStr = inner.parse()?;
		inner.parse::<Token![:]>()?;
		out.push((k, HeaderSpec::parse(&inner)?));
		let _ = inner.parse::<Option<Token![,]>>()?;
	}
	Ok(out)
}

/// OpenAPI Encoding Object (for `multipart/form-data` / `form-urlencoded`).
pub struct EncodingSpec {
	pub content_type: Option<LitStr>,
	pub headers: Vec<(LitStr, HeaderSpec)>,
	pub style: Option<LitStr>,
	pub explode: Option<bool>,
	pub allow_reserved: Option<bool>,
	pub extensions: Extensions,
}

impl Parse for EncodingSpec {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		let inner;
		braced!(inner in input);
		let mut content_type = None;
		let mut headers = Vec::new();
		let mut style = None;
		let mut explode = None;
		let mut allow_reserved = None;
		let mut extensions = Extensions::default();
		while !inner.is_empty() {
			let k: Ident = Ident::parse_any(&inner)?;
			inner.parse::<Token![:]>()?;
			match k.to_string().as_str() {
				"content_type" => content_type = Some(inner.parse()?),
				"headers" => headers = parse_headers_map(&inner)?,
				"style" => style = Some(inner.parse()?),
				"explode" => explode = Some(inner.parse::<LitBool>()?.value()),
				"allow_reserved" => allow_reserved = Some(inner.parse::<LitBool>()?.value()),
				"extensions" => extensions = Extensions::parse_braced(&inner)?,
				other => {
					return Err(syn::Error::new(
						k.span(),
						format!("unknown encoding field `{other}`"),
					));
				}
			}
			let _ = inner.parse::<Option<Token![,]>>()?;
		}
		Ok(Self {
			content_type,
			headers,
			style,
			explode,
			allow_reserved,
			extensions,
		})
	}
}

impl EncodingSpec {
	fn write_into(&self, b: &mut JsonBuilder) {
		b.push_raw("{");
		let mut first = true;
		push_opt_str_field(b, &mut first, "contentType", self.content_type.as_ref());
		if !self.headers.is_empty() {
			if !first {
				b.push_raw(",");
			}
			first = false;
			b.push_raw("\"headers\":{");
			for (i, (k, h)) in self.headers.iter().enumerate() {
				if i > 0 {
					b.push_raw(",");
				}
				b.push_json_str(&k.value());
				b.push_raw(":");
				h.write_into(b);
			}
			b.push_raw("}");
		}
		push_opt_str_field(b, &mut first, "style", self.style.as_ref());
		push_opt_bool_field(b, &mut first, "explode", self.explode);
		push_opt_bool_field(b, &mut first, "allowReserved", self.allow_reserved);
		write_ext_with_first(b, &mut first, &self.extensions);
		b.push_raw("}");
	}
}

/// OpenAPI Media Type Object.
#[derive(Default)]
pub struct MediaTypeSpec {
	pub schema: Option<SchemaExpr>,
	pub example: Option<JsonValueLit>,
	pub examples: Vec<(LitStr, ExampleSpec)>,
	pub encoding: Vec<(LitStr, EncodingSpec)>,
	pub extensions: Extensions,
}

impl Parse for MediaTypeSpec {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		let inner;
		braced!(inner in input);
		let mut spec = Self::default();
		while !inner.is_empty() {
			let k: Ident = Ident::parse_any(&inner)?;
			inner.parse::<Token![:]>()?;
			match k.to_string().as_str() {
				"schema" => spec.schema = Some(SchemaExpr::parse(&inner)?),
				"example" => spec.example = Some(JsonValueLit::parse(&inner)?),
				"examples" => spec.examples = parse_examples_map(&inner)?,
				"encoding" => {
					let enc;
					braced!(enc in inner);
					while !enc.is_empty() {
						let name: LitStr = enc.parse()?;
						enc.parse::<Token![:]>()?;
						spec.encoding.push((name, EncodingSpec::parse(&enc)?));
						let _ = enc.parse::<Option<Token![,]>>()?;
					}
				}
				"extensions" => spec.extensions = Extensions::parse_braced(&inner)?,
				other => {
					return Err(syn::Error::new(
						k.span(),
						format!("unknown media type field `{other}`"),
					));
				}
			}
			let _ = inner.parse::<Option<Token![,]>>()?;
		}
		Ok(spec)
	}
}

impl MediaTypeSpec {
	pub fn collect_refs(&self, schema_refs: &mut SchemaRefs, comp_refs: &mut ComponentRefs) {
		if let Some(ref s) = self.schema {
			s.collect_refs(schema_refs);
		}
		for (_, ex) in &self.examples {
			if let ExampleSpec::Ref(n) = ex {
				comp_refs.examples.push((n.span(), n.value()));
			}
		}
		for (_, enc) in &self.encoding {
			for (_, h) in &enc.headers {
				h.collect_refs(schema_refs, comp_refs);
			}
		}
	}

	pub fn write_into(&self, b: &mut JsonBuilder) {
		b.push_raw("{");
		let mut first = true;
		if let Some(ref s) = self.schema {
			first = false;
			b.push_raw("\"schema\":");
			s.write_into(b);
		}
		if let Some(ref ex) = self.example {
			if !first {
				b.push_raw(",");
			}
			first = false;
			b.push_raw("\"example\":");
			ex.write_into(b);
		}
		if !self.examples.is_empty() {
			if !first {
				b.push_raw(",");
			}
			first = false;
			write_examples_map(b, &self.examples);
		}
		if !self.encoding.is_empty() {
			if !first {
				b.push_raw(",");
			}
			first = false;
			b.push_raw("\"encoding\":{");
			for (i, (k, e)) in self.encoding.iter().enumerate() {
				if i > 0 {
					b.push_raw(",");
				}
				b.push_json_str(&k.value());
				b.push_raw(":");
				e.write_into(b);
			}
			b.push_raw("}");
		}
		write_ext_with_first(b, &mut first, &self.extensions);
		b.push_raw("}");
	}
}

pub fn parse_content_map(input: ParseStream<'_>) -> syn::Result<Vec<(LitStr, MediaTypeSpec)>> {
	let inner;
	braced!(inner in input);
	let mut out = Vec::new();
	while !inner.is_empty() {
		let ct: LitStr = inner.parse()?;
		if inner.peek(Token![=>]) {
			inner.parse::<Token![=>]>()?;
		} else {
			inner.parse::<Token![:]>()?;
		}
		out.push((ct, MediaTypeSpec::parse(&inner)?));
		let _ = inner.parse::<Option<Token![,]>>()?;
	}
	Ok(out)
}

/// OpenAPI Link Object or `$ref`.
pub enum LinkSpec {
	Ref(LitStr),
	Inline {
		operation_ref: Option<LitStr>,
		operation_id: Option<LitStr>,
		parameters: Vec<(LitStr, JsonValueLit)>,
		request_body: Option<JsonValueLit>,
		description: Option<LitStr>,
		server: Option<ServerSpec>,
		extensions: Extensions,
	},
}

impl Parse for LinkSpec {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		if input.peek(Token![ref]) {
			input.parse::<Token![ref]>()?;
			return Ok(Self::Ref(input.parse()?));
		}
		let inner;
		braced!(inner in input);
		let mut operation_ref = None;
		let mut operation_id = None;
		let mut parameters = Vec::new();
		let mut request_body = None;
		let mut description = None;
		let mut server = None;
		let mut extensions = Extensions::default();
		while !inner.is_empty() {
			let k: Ident = Ident::parse_any(&inner)?;
			inner.parse::<Token![:]>()?;
			match k.to_string().as_str() {
				"operation_ref" => operation_ref = Some(inner.parse()?),
				"operation_id" => operation_id = Some(inner.parse()?),
				"parameters" => {
					let pc;
					braced!(pc in inner);
					while !pc.is_empty() {
						let n: LitStr = pc.parse()?;
						pc.parse::<Token![:]>()?;
						parameters.push((n, JsonValueLit::parse(&pc)?));
						let _ = pc.parse::<Option<Token![,]>>()?;
					}
				}
				"request_body" => request_body = Some(JsonValueLit::parse(&inner)?),
				"description" => description = Some(inner.parse()?),
				"server" => server = Some(ServerSpec::parse(&inner)?),
				"extensions" => extensions = Extensions::parse_braced(&inner)?,
				other => {
					return Err(syn::Error::new(
						k.span(),
						format!("unknown link field `{other}`"),
					));
				}
			}
			let _ = inner.parse::<Option<Token![,]>>()?;
		}
		if operation_ref.is_some() && operation_id.is_some() {
			return Err(syn::Error::new(
				Span::call_site(),
				"link cannot specify both `operation_ref` and `operation_id`",
			));
		}
		Ok(Self::Inline {
			operation_ref,
			operation_id,
			parameters,
			request_body,
			description,
			server,
			extensions,
		})
	}
}

impl LinkSpec {
	pub fn write_into(&self, b: &mut JsonBuilder) {
		match self {
			Self::Ref(name) => write_component_ref(b, "links", &name.value()),
			Self::Inline {
				operation_ref,
				operation_id,
				parameters,
				request_body,
				description,
				server,
				extensions,
			} => {
				b.push_raw("{");
				let mut first = true;
				push_opt_str_field(b, &mut first, "operationRef", operation_ref.as_ref());
				push_opt_str_field(b, &mut first, "operationId", operation_id.as_ref());
				if !parameters.is_empty() {
					if !first {
						b.push_raw(",");
					}
					first = false;
					b.push_raw("\"parameters\":{");
					for (i, (k, v)) in parameters.iter().enumerate() {
						if i > 0 {
							b.push_raw(",");
						}
						b.push_json_str(&k.value());
						b.push_raw(":");
						v.write_into(b);
					}
					b.push_raw("}");
				}
				if let Some(rb) = request_body {
					if !first {
						b.push_raw(",");
					}
					first = false;
					b.push_raw("\"requestBody\":");
					rb.write_into(b);
				}
				push_opt_str_field(b, &mut first, "description", description.as_ref());
				if let Some(s) = server {
					if !first {
						b.push_raw(",");
					}
					first = false;
					b.push_raw("\"server\":");
					s.write_into(b);
				}
				write_ext_with_first(b, &mut first, extensions);
				b.push_raw("}");
			}
		}
	}
}

pub fn parse_links_map(input: ParseStream<'_>) -> syn::Result<Vec<(LitStr, LinkSpec)>> {
	let inner;
	braced!(inner in input);
	let mut out = Vec::new();
	while !inner.is_empty() {
		let k: LitStr = inner.parse()?;
		inner.parse::<Token![:]>()?;
		out.push((k, LinkSpec::parse(&inner)?));
		let _ = inner.parse::<Option<Token![,]>>()?;
	}
	Ok(out)
}

/// Reusable OpenAPI 3.0.3 `components` section.
#[derive(Default)]
pub struct ComponentsSpec {
	pub schemas: Vec<(LitStr, SchemaExpr)>,
	pub rust_schemas: Vec<Path>,
	pub security_schemes: Vec<(LitStr, SecuritySchemeSpec)>,
	pub parameters: Vec<(LitStr, ParamSpec)>,
	pub responses: Vec<(LitStr, ResponseSpec)>,
	pub request_bodies: Vec<(LitStr, RequestBodySpec)>,
	pub headers: Vec<(LitStr, HeaderSpec)>,
	pub examples: Vec<(LitStr, ExampleSpec)>,
	pub links: Vec<(LitStr, LinkSpec)>,
	pub callbacks: Vec<(LitStr, crate::spec::CallbackSpec)>,
	pub extensions: Extensions,
}

impl ComponentsSpec {
	pub fn parse_braced(input: ParseStream<'_>) -> syn::Result<Self> {
		let inner;
		braced!(inner in input);
		let mut c = Self::default();
		while !inner.is_empty() {
			let k: Ident = Ident::parse_any(&inner)?;
			inner.parse::<Token![:]>()?;
			match k.to_string().as_str() {
				"schemas" => {
					let sc;
					braced!(sc in inner);
					while !sc.is_empty() {
						let name: LitStr = sc.parse()?;
						sc.parse::<Token![:]>()?;
						c.schemas.push((name, SchemaExpr::parse(&sc)?));
						let _ = sc.parse::<Option<Token![,]>>()?;
					}
				}
				"security_schemes" => {
					c.security_schemes = parse_security_schemes_map(&inner)?;
				}
				"parameters" => {
					let pc;
					braced!(pc in inner);
					while !pc.is_empty() {
						let name: LitStr = pc.parse()?;
						pc.parse::<Token![:]>()?;
						c.parameters.push((name, ParamSpec::parse(&pc)?));
						let _ = pc.parse::<Option<Token![,]>>()?;
					}
				}
				"responses" => {
					let rc;
					braced!(rc in inner);
					while !rc.is_empty() {
						let name: LitStr = rc.parse()?;
						rc.parse::<Token![:]>()?;
						c.responses.push((name, ResponseSpec::parse_unnamed(&rc)?));
						let _ = rc.parse::<Option<Token![,]>>()?;
					}
				}
				"request_bodies" => {
					let bc;
					braced!(bc in inner);
					while !bc.is_empty() {
						let name: LitStr = bc.parse()?;
						bc.parse::<Token![:]>()?;
						c.request_bodies.push((name, RequestBodySpec::parse(&bc)?));
						let _ = bc.parse::<Option<Token![,]>>()?;
					}
				}
				"headers" => c.headers = parse_headers_map(&inner)?,
				"examples" => c.examples = parse_examples_map(&inner)?,
				"links" => c.links = parse_links_map(&inner)?,
				"callbacks" => c.callbacks = crate::spec::parse_callbacks_map(&inner)?,
				"extensions" => c.extensions = Extensions::parse_braced(&inner)?,
				other => {
					return Err(syn::Error::new(
						k.span(),
						format!("unknown components field `{other}`"),
					));
				}
			}
			let _ = inner.parse::<Option<Token![,]>>()?;
		}
		Ok(c)
	}

	pub fn is_empty(&self, extra_rust_schemas: usize) -> bool {
		self.schemas.is_empty()
			&& self.rust_schemas.is_empty()
			&& extra_rust_schemas == 0
			&& self.security_schemes.is_empty()
			&& self.parameters.is_empty()
			&& self.responses.is_empty()
			&& self.request_bodies.is_empty()
			&& self.headers.is_empty()
			&& self.examples.is_empty()
			&& self.links.is_empty()
			&& self.callbacks.is_empty()
			&& self.extensions.is_empty()
	}
}

pub fn parse_security_schemes_map(
	input: ParseStream<'_>,
) -> syn::Result<Vec<(LitStr, SecuritySchemeSpec)>> {
	let inner;
	braced!(inner in input);
	let mut out = Vec::new();
	while !inner.is_empty() {
		let k: LitStr = inner.parse()?;
		inner.parse::<Token![:]>()?;
		out.push((k, SecuritySchemeSpec::parse(&inner)?));
		let _ = inner.parse::<Option<Token![,]>>()?;
	}
	Ok(out)
}

/// Collected component `$ref` usages across the spec for compile-time drift
/// verification.
#[derive(Default)]
pub struct ComponentRefs {
	pub parameters: Vec<(Span, String)>,
	pub responses: Vec<(Span, String)>,
	pub request_bodies: Vec<(Span, String)>,
	pub headers: Vec<(Span, String)>,
	pub examples: Vec<(Span, String)>,
	pub links: Vec<(Span, String)>,
	pub callbacks: Vec<(Span, String)>,
}

pub fn write_component_ref(b: &mut JsonBuilder, section: &str, name: &str) {
	b.push_raw("{\"$ref\":\"#/components/");
	b.push_raw(section);
	b.push_raw("/");
	b.push_raw(&crate::json::escape_json_str(name));
	b.push_raw("\"}");
}

pub fn write_examples_map(b: &mut JsonBuilder, examples: &[(LitStr, ExampleSpec)]) {
	b.push_raw("\"examples\":{");
	for (i, (k, ex)) in examples.iter().enumerate() {
		if i > 0 {
			b.push_raw(",");
		}
		b.push_json_str(&k.value());
		b.push_raw(":");
		ex.write_into(b);
	}
	b.push_raw("}");
}

pub fn push_opt_str_field(b: &mut JsonBuilder, first: &mut bool, key: &str, val: Option<&LitStr>) {
	if let Some(v) = val {
		if !*first {
			b.push_raw(",");
		}
		*first = false;
		b.push_json_str(key);
		b.push_raw(":");
		b.push_json_str(&v.value());
	}
}

pub fn push_opt_bool_field(b: &mut JsonBuilder, first: &mut bool, key: &str, val: Option<bool>) {
	if let Some(v) = val {
		if !*first {
			b.push_raw(",");
		}
		*first = false;
		b.push_json_str(key);
		b.push_raw(if v { ":true" } else { ":false" });
	}
}

pub fn write_ext_with_first(b: &mut JsonBuilder, first: &mut bool, ext: &Extensions) {
	for (_, k, v) in &ext.0 {
		if !*first {
			b.push_raw(",");
		}
		*first = false;
		b.push_json_str(k);
		b.push_raw(":");
		v.write_into(b);
	}
}
