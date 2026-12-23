//! Compile-time JSON escaping, static byte/string concatenation builder,
//! arbitrary static JSON literals, and OpenAPI `x-*` vendor extensions.

use proc_macro2::{Literal, Span, TokenStream as TokenStream2};
use quote::quote;
use syn::ext::IdentExt as _;
use syn::parse::{Parse, ParseStream};
use syn::{Expr, Lit, LitBool, LitFloat, LitInt, LitStr, Token, braced, bracketed};

/// Escapes `input` according to RFC 8259 JSON string rules (without outer
/// quotes).
pub fn escape_json_str(input: &str) -> String {
	let mut out = String::with_capacity(input.len());
	for ch in input.chars() {
		match ch {
			'"' => out.push_str("\\\""),
			'\\' => out.push_str("\\\\"),
			'\u{08}' => out.push_str("\\b"),
			'\u{0C}' => out.push_str("\\f"),
			'\n' => out.push_str("\\n"),
			'\r' => out.push_str("\\r"),
			'\t' => out.push_str("\\t"),
			c if (c as u32) < 0x20 => {
				use std::fmt::Write as _;
				let _ = write!(&mut out, "\\u{:04x}", c as u32);
			}
			c => out.push(c),
		}
	}
	out
}

/// Quotes and escapes `input` as a JSON string literal.
pub fn quote_json_str(input: &str) -> String {
	let mut out = String::with_capacity(input.len() + 2);
	out.push('"');
	out.push_str(&escape_json_str(input));
	out.push('"');
	out
}

/// Arbitrary compile-time static JSON value literal (used for `example`,
/// `examples`, `default`, `enum`, `links.parameters`, `links.request_body`, and
/// `x-*` vendor extensions).
#[derive(Clone, Debug)]
pub enum JsonValueLit {
	Null,
	Bool(bool),
	Number(String),
	Str(String),
	Array(Vec<JsonValueLit>),
	Object(Vec<(String, JsonValueLit)>),
}

impl Parse for JsonValueLit {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		if input.peek(syn::token::Bracket) {
			let inner;
			bracketed!(inner in input);
			let mut items = Vec::new();
			while !inner.is_empty() {
				items.push(Self::parse(&inner)?);
				if inner.peek(Token![,]) {
					inner.parse::<Token![,]>()?;
				} else {
					break;
				}
			}
			return Ok(Self::Array(items));
		}
		if input.peek(syn::token::Brace) {
			let inner;
			braced!(inner in input);
			let mut entries = Vec::new();
			while !inner.is_empty() {
				let key = if inner.peek(LitStr) {
					inner.parse::<LitStr>()?.value()
				} else {
					syn::Ident::parse_any(&inner)?.to_string()
				};
				inner.parse::<Token![:]>()?;
				let val = Self::parse(&inner)?;
				entries.push((key, val));
				if inner.peek(Token![,]) {
					inner.parse::<Token![,]>()?;
				} else {
					break;
				}
			}
			return Ok(Self::Object(entries));
		}
		if input.peek(LitStr) {
			return Ok(Self::Str(input.parse::<LitStr>()?.value()));
		}
		if input.peek(LitBool) {
			return Ok(Self::Bool(input.parse::<LitBool>()?.value()));
		}
		if input.peek(syn::Ident) {
			let kw: syn::Ident = input.parse()?;
			if kw == "null" {
				return Ok(Self::Null);
			}
			return Err(syn::Error::new(
				kw.span(),
				format!(
					"expected JSON literal (`null`, bool, number, string, array, object), got `{kw}`"
				),
			));
		}
		Ok(Self::Number(parse_number_raw(input)?))
	}
}

impl JsonValueLit {
	/// Parses a `JsonValueLit` from a `syn::Expr` (used inside
	/// `#[openapi(...)]` attributes).
	pub fn from_expr(expr: &Expr) -> syn::Result<Self> {
		match expr {
			Expr::Lit(el) => match &el.lit {
				Lit::Str(s) => Ok(Self::Str(s.value())),
				Lit::Int(i) => Ok(Self::Number(i.base10_digits().to_owned())),
				Lit::Float(f) => Ok(Self::Number(f.base10_digits().to_owned())),
				Lit::Bool(b) => Ok(Self::Bool(b.value)),
				_ => Err(syn::Error::new_spanned(
					expr,
					"unsupported literal for OpenAPI JSON value",
				)),
			},
			Expr::Unary(u) if matches!(u.op, syn::UnOp::Neg(_)) => match u.expr.as_ref() {
				Expr::Lit(el) => match &el.lit {
					Lit::Int(i) => Ok(Self::Number(format!("-{}", i.base10_digits()))),
					Lit::Float(f) => Ok(Self::Number(format!("-{}", f.base10_digits()))),
					_ => Err(syn::Error::new_spanned(
						expr,
						"unsupported negated literal for OpenAPI JSON value",
					)),
				},
				_ => Err(syn::Error::new_spanned(
					expr,
					"unsupported negated expression for OpenAPI JSON value",
				)),
			},
			Expr::Path(ep) if ep.path.is_ident("null") => Ok(Self::Null),
			Expr::Array(arr) => {
				let mut items = Vec::with_capacity(arr.elems.len());
				for elem in &arr.elems {
					items.push(Self::from_expr(elem)?);
				}
				Ok(Self::Array(items))
			}
			_ => Err(syn::Error::new_spanned(
				expr,
				"expected string, number, boolean, `null`, or array literal",
			)),
		}
	}

	/// Emits this value as compact RFC 8259 JSON.
	pub fn write_into(&self, b: &mut JsonBuilder) {
		match self {
			Self::Null => b.push_raw("null"),
			Self::Bool(v) => b.push_raw(if *v { "true" } else { "false" }),
			Self::Number(n) => b.push_raw(n),
			Self::Str(s) => b.push_json_str(s),
			Self::Array(items) => {
				b.push_raw("[");
				for (i, item) in items.iter().enumerate() {
					if i > 0 {
						b.push_raw(",");
					}
					item.write_into(b);
				}
				b.push_raw("]");
			}
			Self::Object(entries) => {
				b.push_raw("{");
				for (i, (k, v)) in entries.iter().enumerate() {
					if i > 0 {
						b.push_raw(",");
					}
					b.push_json_str(k);
					b.push_raw(":");
					v.write_into(b);
				}
				b.push_raw("}");
			}
		}
	}
}

/// Parses a signed integer or floating-point literal into its raw JSON text.
pub fn parse_number_raw(input: ParseStream<'_>) -> syn::Result<String> {
	let neg = input.parse::<Option<Token![-]>>()?.is_some();
	let digits = if input.peek(LitFloat) {
		input.parse::<LitFloat>()?.base10_digits().to_owned()
	} else if input.peek(LitInt) {
		input.parse::<LitInt>()?.base10_digits().to_owned()
	} else {
		return Err(input.error("expected integer or floating-point literal"));
	};
	if neg {
		Ok(format!("-{digits}"))
	} else {
		Ok(digits)
	}
}

/// OpenAPI specification vendor extensions (`x-*` properties).
#[derive(Default, Clone, Debug)]
pub struct Extensions(pub Vec<(Span, String, JsonValueLit)>);

impl Extensions {
	/// Parses `{ "x-foo": <JsonValueLit>, ... }` and rejects any key not
	/// starting with `"x-"`.
	pub fn parse_braced(input: ParseStream<'_>) -> syn::Result<Self> {
		let inner;
		braced!(inner in input);
		let mut entries = Vec::new();
		while !inner.is_empty() {
			let key_lit: LitStr = inner.parse()?;
			let key = key_lit.value();
			if !key.starts_with("x-") || key.len() < 3 {
				return Err(syn::Error::new(
					key_lit.span(),
					format!("OpenAPI extension key `{key}` must start with `x-`"),
				));
			}
			inner.parse::<Token![:]>()?;
			let val = JsonValueLit::parse(&inner)?;
			entries.push((key_lit.span(), key, val));
			if inner.peek(Token![,]) {
				inner.parse::<Token![,]>()?;
			} else {
				break;
			}
		}
		Ok(Self(entries))
	}

	pub fn is_empty(&self) -> bool {
		self.0.is_empty()
	}

	/// Emits `,"x-...":...` pairs into an already-open JSON object.
	pub fn write_fields_into(&self, b: &mut JsonBuilder) {
		for (_, k, v) in &self.0 {
			b.push_raw(",");
			b.push_json_str(k);
			b.push_raw(":");
			v.write_into(b);
		}
	}
}

/// A chunk inside a statically constructed JSON document.
#[derive(Clone)]
pub enum JsonFragment {
	/// Raw valid JSON bytes known directly inside the proc-macro.
	Literal(String),
	/// A `const`-evaluable `&'static str` expression (e.g. from `OpenApiSchema`).
	Expr(TokenStream2),
}

/// Accumulates static JSON chunks, coalescing adjacent literals to minimize
/// `const` concatenation parts.
#[derive(Default)]
pub struct JsonBuilder {
	fragments: Vec<JsonFragment>,
}

impl JsonBuilder {
	pub fn new() -> Self {
		Self {
			fragments: Vec::new(),
		}
	}

	pub fn push_raw(&mut self, text: &str) {
		if text.is_empty() {
			return;
		}
		if let Some(JsonFragment::Literal(existing)) = self.fragments.last_mut() {
			existing.push_str(text);
		} else {
			self.fragments.push(JsonFragment::Literal(text.to_owned()));
		}
	}

	pub fn push_json_str(&mut self, value: &str) {
		self.push_raw(&quote_json_str(value));
	}

	pub fn push_expr(&mut self, expr: TokenStream2) {
		self.fragments.push(JsonFragment::Expr(expr));
	}

	#[cfg(test)]
	pub fn fragments(&self) -> &[JsonFragment] {
		&self.fragments
	}

	/// Emits a `const`-evaluable expression of type `&'static [u8]`.
	pub fn emit_static_bytes(&self) -> TokenStream2 {
		match self.fragments.as_slice() {
			[] => quote! { b"" as &'static [u8] },
			[JsonFragment::Literal(lit)] => {
				let bytes = Literal::byte_string(lit.as_bytes());
				quote! { #bytes as &'static [u8] }
			}
			_ => {
				let parts: Vec<TokenStream2> = self
					.fragments
					.iter()
					.map(|frag| match frag {
						JsonFragment::Literal(lit) => {
							let bytes = Literal::byte_string(lit.as_bytes());
							quote! { #bytes }
						}
						JsonFragment::Expr(expr) => quote! { (#expr).as_bytes() },
					})
					.collect();
				quote! {{
					const __SDK_OAPI_PARTS: &[&[u8]] = &[#(#parts),*];
					const __SDK_OAPI_LEN: usize =
						::sdk_firmware::net::http::openapi::__private::concat_len(__SDK_OAPI_PARTS);
					const __SDK_OAPI_BYTES: [u8; __SDK_OAPI_LEN] =
						::sdk_firmware::net::http::openapi::__private::concat_bytes(__SDK_OAPI_PARTS);
					const __SDK_OAPI_SLICE: &'static [u8] = &__SDK_OAPI_BYTES;
					__SDK_OAPI_SLICE
				}}
			}
		}
	}

	/// Emits a `const`-evaluable expression of type `&'static str`.
	pub fn emit_static_str(&self) -> TokenStream2 {
		match self.fragments.as_slice() {
			[] => quote! { "" },
			[JsonFragment::Literal(lit)] => {
				let mut tok = Literal::string(lit);
				tok.set_span(Span::call_site());
				quote! { #tok }
			}
			_ => {
				let parts: Vec<TokenStream2> = self
					.fragments
					.iter()
					.map(|frag| match frag {
						JsonFragment::Literal(lit) => {
							let bytes = Literal::byte_string(lit.as_bytes());
							quote! { #bytes }
						}
						JsonFragment::Expr(expr) => quote! { (#expr).as_bytes() },
					})
					.collect();
				quote! {{
					const __SDK_OAPI_PARTS: &[&[u8]] = &[#(#parts),*];
					const __SDK_OAPI_LEN: usize =
						::sdk_firmware::net::http::openapi::__private::concat_len(__SDK_OAPI_PARTS);
					const __SDK_OAPI_BYTES: [u8; __SDK_OAPI_LEN] =
						::sdk_firmware::net::http::openapi::__private::concat_bytes(__SDK_OAPI_PARTS);
					const __SDK_OAPI_STR: &'static str =
						::sdk_firmware::net::http::openapi::__private::const_str_from_bytes(&__SDK_OAPI_BYTES);
					__SDK_OAPI_STR
				}}
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn escapes_rfc8259_characters() {
		assert_eq!(escape_json_str("hello"), "hello");
		assert_eq!(
			escape_json_str("a\"b\\c\nd\re\tf\u{08}\u{0C}\u{01}\u{1F}"),
			"a\\\"b\\\\c\\nd\\re\\tf\\b\\f\\u0001\\u001f"
		);
		assert_eq!(quote_json_str("hi \"you\""), "\"hi \\\"you\\\"\"");
	}

	#[test]
	fn coalesces_adjacent_literals() {
		let mut b = JsonBuilder::new();
		b.push_raw("{");
		b.push_json_str("k");
		b.push_raw(":");
		b.push_expr(quote! { FOO });
		b.push_raw("}");
		assert_eq!(b.fragments().len(), 3);
		match &b.fragments()[0] {
			JsonFragment::Literal(s) => assert_eq!(s, "{\"k\":"),
			JsonFragment::Expr(_) => panic!("expected literal"),
		}
		assert!(matches!(b.fragments()[1], JsonFragment::Expr(_)));
		match &b.fragments()[2] {
			JsonFragment::Literal(s) => assert_eq!(s, "}"),
			JsonFragment::Expr(_) => panic!("expected literal"),
		}
	}
}
