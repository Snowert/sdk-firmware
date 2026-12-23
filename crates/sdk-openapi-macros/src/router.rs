//! `openapi_router!` unified HTTP dispatch + compile-time OpenAPI 3.0.3 spec.

use std::collections::BTreeMap;

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::ext::IdentExt as _;
use syn::parse::{Parse, ParseStream};
use syn::{Ident, LitStr, Path, Token, Visibility, braced, parse_macro_input};

use crate::spec::{
	OperationSpec, PathEntry, SpecBody, SpecBodyBuilder, emit_openapi_doc_expr, validate_method,
	validate_path_template,
};

struct RouterInput {
	vis: Visibility,
	streaming: bool,
	router_name: Ident,
	target_type: syn::Type,
	spec: SpecBody,
	routes: Vec<RouteArm>,
	fallback: Option<Path>,
	swagger: Option<Path>,
}

struct RouteArm {
	method: &'static str,
	path: LitStr,
	params: Vec<String>,
	handler: Path,
}

impl Parse for RouterInput {
	fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
		let vis: Visibility = input.parse()?;
		let mut streaming = false;
		if input.peek(Ident) {
			let kw: Ident = input.parse()?;
			if kw == "streaming" {
				streaming = true;
				let router_kw: Ident = input.parse()?;
				if router_kw != "router" {
					return Err(syn::Error::new(router_kw.span(), "expected `router`"));
				}
			} else if kw != "router" {
				return Err(syn::Error::new(
					kw.span(),
					"expected `router` or `streaming router`",
				));
			}
		} else {
			return Err(input.error("expected `router` or `streaming router`"));
		}

		let router_name: Ident = input.parse()?;
		input.parse::<Token![for]>()?;
		let target_type: syn::Type = input.parse()?;

		let body;
		braced!(body in input);

		let mut builder = SpecBodyBuilder::default();
		let mut raw_routes: Vec<(Span, &'static str, LitStr, Vec<String>, Path, OperationSpec)> =
			Vec::new();
		let mut fallback = None;
		let mut swagger: Option<(Span, Path)> = None;

		while !body.is_empty() {
			let key: Ident = Ident::parse_any(&body)?;
			body.parse::<Token![:]>()?;
			match key.to_string().as_str() {
				"routes" => {
					let content;
					braced!(content in body);
					while !content.is_empty() {
						let method_ident: Ident = content.parse()?;
						let method = validate_method(&method_ident)?;
						let path: LitStr = content.parse()?;
						let params = validate_path_template(&path.value(), path.span())?;
						content.parse::<Token![=>]>()?;
						let handler: Path = content.parse()?;
						let op_content;
						braced!(op_content in content);
						let op = OperationSpec::parse(&op_content)?;
						raw_routes.push((method_ident.span(), method, path, params, handler, op));
						let _ = content.parse::<Option<Token![,]>>()?;
					}
				}
				"fallback" => fallback = Some(body.parse::<Path>()?),
				"swagger" => swagger = Some((key.span(), body.parse::<Path>()?)),
				_ => {
					if !builder.parse_field(&key, &body)? {
						return Err(syn::Error::new(
							key.span(),
							format!("unknown openapi_router! field `{key}`"),
						));
					}
				}
			}
			let _ = body.parse::<Option<Token![,]>>()?;
		}

		// Group operations by path while preserving declaration order;
		// `builder.finish(...)` runs full `validate_spec` drift checks.
		let mut grouped: Vec<PathEntry> = Vec::new();
		let mut index_map: BTreeMap<String, usize> = BTreeMap::new();
		let mut routes = Vec::with_capacity(raw_routes.len());
		for (span, method, path, params, handler, op) in raw_routes {
			let p = path.value();
			let idx = if let Some(&existing) = index_map.get(&p) {
				existing
			} else {
				let idx = grouped.len();
				index_map.insert(p, idx);
				grouped.push(PathEntry::empty(path.clone()));
				idx
			};
			grouped[idx].operations.push((span, method, op));
			routes.push(RouteArm {
				method,
				path,
				params,
				handler,
			});
		}

		if let Some((span, _)) = &swagger
			&& !streaming
		{
			return Err(syn::Error::new(
				*span,
				"`swagger: ...` requires `streaming router` so Swagger UI assets can be streamed from an AWBP flash partition",
			));
		}

		let spec = builder.finish("openapi_router!", grouped)?;
		Ok(Self {
			vis,
			streaming,
			router_name,
			target_type,
			spec,
			routes,
			fallback,
			swagger: swagger.map(|(_, path)| path),
		})
	}
}

/// Testable `proc_macro2` expansion entry point for `openapi_router!`.
#[cfg(test)]
pub fn expand_router_tokens(input: TokenStream2) -> syn::Result<TokenStream2> {
	let parsed: RouterInput = syn::parse2(input)?;
	Ok(emit_router(&parsed))
}

pub fn expand_openapi_router(input: TokenStream) -> TokenStream {
	let parsed = parse_macro_input!(input as RouterInput);
	emit_router(&parsed).into()
}

fn emit_router(parsed: &RouterInput) -> TokenStream2 {
	let vis = &parsed.vis;
	let router_name = &parsed.router_name;
	let target_type = &parsed.target_type;
	let doc_expr = emit_openapi_doc_expr(&parsed.spec);

	let mut dispatch_arms = Vec::with_capacity(parsed.routes.len());
	for route in &parsed.routes {
		let method = route.method;
		let path_lit = &route.path;
		let handler = &route.handler;
		let param_count = route.params.len();
		if param_count == 0 {
			if parsed.streaming {
				dispatch_arms.push(quote! {
					if request.method == #method && request.path == #path_lit {
						#handler(&mut self.0, request, response_body, sender).await;
						return;
					}
				});
			} else {
				dispatch_arms.push(quote! {
					if request.method == #method && request.path == #path_lit {
						return #handler(&mut self.0, request, response_body).await;
					}
				});
			}
		} else {
			let idents: Vec<Ident> = (0..param_count)
				.map(|i| format_ident!("__sdk_oapi_p{i}"))
				.collect();
			if parsed.streaming {
				dispatch_arms.push(quote! {
					if request.method == #method {
						if let ::core::option::Option::Some([#(#idents),*]) =
							::sdk_firmware::net::http::openapi::match_path_params::<#param_count>(
								request.path,
								#path_lit,
							)
						{
							#handler(&mut self.0, request, response_body, sender, #(#idents),*).await;
							return;
						}
					}
				});
			} else {
				dispatch_arms.push(quote! {
					if request.method == #method {
						if let ::core::option::Option::Some([#(#idents),*]) =
							::sdk_firmware::net::http::openapi::match_path_params::<#param_count>(
								request.path,
								#path_lit,
							)
						{
							return #handler(&mut self.0, request, response_body, #(#idents),*).await;
						}
					}
				});
			}
		}
	}

	let handler_impl = if parsed.streaming {
		let fallback_expr = match &parsed.fallback {
			Some(fb) => quote! { #fb(&mut self.0, request, response_body, sender).await; },
			None => quote! {
				let _ = sender
					.send(::sdk_firmware::net::http::HEADER_NOT_FOUND, b"Not found")
					.await;
			},
		};
		let swagger_dispatch = match &parsed.swagger {
			Some(open_fn) => quote! {
				if request.method == "GET" {
					if let ::core::option::Option::Some(base) =
						::sdk_firmware::net::http::openapi::swagger_redirect_location(
							request.path,
							Self::OPENAPI.docs_path(),
						)
					{
						let _ =
							::sdk_firmware::net::http::openapi::send_swagger_redirect(base, sender)
								.await;
						return;
					}
					if ::sdk_firmware::net::http::openapi::is_swagger_asset_request(
						request.path,
						Self::OPENAPI.docs_path(),
					) {
						let reader = #open_fn(&mut self.0);
						::sdk_firmware::net::http::openapi::send_swagger_asset_from_reader(
							&Self::OPENAPI,
							reader,
							&request,
							response_body,
							sender,
						)
						.await;
						return;
					}
				}
			},
			None => quote! {},
		};
		quote! {
			impl ::sdk_firmware::net::http::server::StreamingHandler for #router_name {
				async fn handle<'a, 'sock>(
					&'a mut self,
					request: ::sdk_firmware::net::http::ParsedRequest<'a>,
					response_body: &'a mut [u8],
					sender: ::sdk_firmware::net::http::server::ResponseSender<'a, 'sock>,
				) where
					'sock: 'a,
				{
					if let ::core::option::Option::Some((header, body)) =
						Self::OPENAPI.match_request(&request)
					{
						let _ = sender.send(header, body).await;
						return;
					}
					#swagger_dispatch
					#(#dispatch_arms)*
					#fallback_expr
				}
			}
		}
	} else {
		let fallback_expr = match &parsed.fallback {
			Some(fb) => quote! { #fb(&mut self.0, request, response_body).await },
			None => quote! { ::sdk_firmware::net::http::server::not_found() },
		};
		quote! {
			impl ::sdk_firmware::net::http::server::Handler for #router_name {
				async fn handle<'a>(
					&'a mut self,
					request: ::sdk_firmware::net::http::ParsedRequest<'a>,
					response_body: &'a mut [u8],
				) -> ::sdk_firmware::net::http::server::Response<'a> {
					if let ::core::option::Option::Some(resp) = Self::OPENAPI.try_handle(&request) {
						return resp;
					}
					#(#dispatch_arms)*
					#fallback_expr
				}
			}
		}
	};

	quote! {
		#vis struct #router_name(#vis #target_type);

		impl #router_name {
			/// Compile-time static OpenAPI 3.0.3 documentation for this router.
			pub const OPENAPI: ::sdk_firmware::net::http::openapi::OpenApiDoc = #doc_expr;

			/// Wraps `inner` in the OpenAPI-documented router.
			pub const fn new(inner: #target_type) -> Self {
				Self(inner)
			}

			/// Returns a shared reference to the wrapped target.
			pub const fn inner(&self) -> &#target_type {
				&self.0
			}

			/// Returns a mutable reference to the wrapped target.
			pub fn inner_mut(&mut self) -> &mut #target_type {
				&mut self.0
			}

			/// Unwraps and returns the inner target.
			pub fn into_inner(self) -> #target_type {
				self.0
			}
		}

		#handler_impl
	}
}
