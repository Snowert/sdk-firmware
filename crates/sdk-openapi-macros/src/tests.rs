//! Compile-time validation, drift-detection, and error-regression tests for
//! `openapi!`, `openapi_router!`, and `#[derive(OpenApiSchema)]`.

use quote::quote;

use crate::router::expand_router_tokens;
use crate::schema_derive::expand_derive_tokens;
use crate::spec::expand_openapi_tokens;

fn expect_err(res: syn::Result<proc_macro2::TokenStream>, needle: &str) {
	match res {
		Ok(tokens) => panic!("expected error containing `{needle}`, got Ok({tokens})"),
		Err(err) => {
			let msg = err.to_string();
			assert!(
				msg.contains(needle),
				"expected error containing `{needle}`, got `{msg}`"
			);
		}
	}
}

#[test]
fn rejects_missing_title_and_version() {
	expect_err(
		expand_openapi_tokens(quote! { static D = { version: "1.0.0" }; }),
		"title",
	);
	expect_err(
		expand_openapi_tokens(quote! { static D = { title: "Demo" }; }),
		"version",
	);
}

#[test]
fn rejects_duplicate_operations_in_openapi_and_router() {
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: {
					"/a" => {
						GET { summary: "1" },
						GET { summary: "2" },
					},
				},
			};
		}),
		"duplicate OpenAPI operation `GET /a`",
	);

	expect_err(
		expand_router_tokens(quote! {
			router R for App {
				title: "D",
				version: "1",
				routes: {
					GET "/a" => App::h1 { summary: "1" },
					GET "/a" => App::h2 { summary: "2" },
				},
			}
		}),
		"duplicate OpenAPI operation `GET /a`",
	);
}

#[test]
fn rejects_duplicate_operation_id() {
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: {
					"/a" => { GET { operation_id: "same" } },
					"/b" => { POST { operation_id: "same" } },
				},
			};
		}),
		"duplicate OpenAPI operationId `same`",
	);
}

#[test]
fn rejects_path_param_drift_on_path_item_and_operation() {
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: {
					"/led/{channel}" => {
						GET {
							params: { path "wrong": integer },
						},
					},
				},
			};
		}),
		"does not match any `{param}` placeholder",
	);

	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: {
					"/led/{channel}" => {
						params: { path "ch": integer },
						GET { summary: "ok" },
					},
				},
			};
		}),
		"does not match any `{param}` placeholder",
	);
}

#[test]
fn rejects_undeclared_security_schemes() {
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				security: ["bearerAuth"],
			};
		}),
		"undeclared security scheme `bearerAuth`",
	);

	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				security_schemes: {
					"apiKey": api_key { name: "X-Key", in: header },
				},
				paths: {
					"/secret" => {
						GET {
							security: ["missingScheme"],
						},
					},
				},
			};
		}),
		"undeclared security scheme `missingScheme`",
	);
}

#[test]
fn rejects_undeclared_component_refs() {
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: {
					"/a" => { GET { params: { ref "MissingParam" } } },
				},
			};
		}),
		"#/components/parameters/MissingParam",
	);
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: {
					"/a" => { GET { responses: { 404 => ref "MissingResp" } } },
				},
			};
		}),
		"#/components/responses/MissingResp",
	);
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: {
					"/a" => { POST { request_body: ref "MissingBody" } },
				},
			};
		}),
		"#/components/requestBodies/MissingBody",
	);
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: {
					"/a" => {
						GET {
							responses: {
								200 => {
									description: "ok",
									headers: { "X-Rate": ref "MissingHdr" },
								},
							},
						},
					},
				},
			};
		}),
		"#/components/headers/MissingHdr",
	);
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: {
					"/a" => {
						GET {
							responses: {
								200 => ("ok", "application/json", examples: { "ex": ref "MissingEx" }),
							},
						},
					},
				},
			};
		}),
		"#/components/examples/MissingEx",
	);
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: {
					"/a" => {
						GET {
							responses: {
								200 => {
									description: "ok",
									links: { "next": ref "MissingLink" },
								},
							},
						},
					},
				},
			};
		}),
		"#/components/links/MissingLink",
	);
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: {
					"/a" => {
						POST {
							callbacks: { "cb": ref "MissingCb" },
						},
					},
				},
			};
		}),
		"#/components/callbacks/MissingCb",
	);
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: {
					"/a" => {
						GET {
							responses: {
								200 => ("ok", "application/json", schema: ref_schema("MissingSchema")),
							},
						},
					},
				},
			};
		}),
		"#/components/schemas/MissingSchema",
	);
}

#[test]
fn rejects_invalid_extension_keys_statuses_and_paths() {
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				extensions: { "bad": 1 },
			};
		}),
		"must start with `x-`",
	);
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: { "/a" => { GET { responses: { 99 => ("bad") } } } },
			};
		}),
		"100..=599",
	);
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: { "/a" => { GET { responses: { 600 => ("bad") } } } },
			};
		}),
		"100..=599",
	);
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: { "/a" => { GET { responses: { "6XX" => ("bad") } } } },
			};
		}),
		"1XX",
	);
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: { "no_slash" => { GET {} } },
			};
		}),
		"must start with `/`",
	);
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: { "/a/{unclosed" => { GET {} } },
			};
		}),
		"unclosed `{`",
	);
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: { "/a/{}" => { GET {} } },
			};
		}),
		"empty `{}`",
	);
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: { "/a/{{nested}}" => { GET {} } },
			};
		}),
		"nested `{`",
	);
	expect_err(
		expand_openapi_tokens(quote! {
			static D = {
				title: "D",
				version: "1",
				paths: { "/a" => { FOO {} } },
			};
		}),
		"unsupported HTTP method",
	);
}

#[test]
fn rejects_invalid_derive_configurations() {
	expect_err(
		expand_derive_tokens(quote! {
			#[openapi(rename_all = "kebab-case")]
			enum Bad { A }
		}),
		"unsupported rename_all",
	);
	expect_err(
		expand_derive_tokens(quote! {
			#[openapi(tag = "kind")]
			enum BadTagged { Pair(u8, u8) }
		}),
		"internally tagged enums",
	);
}

#[test]
fn accepts_full_openapi_3_0_3_features_and_security_override() {
	let ok = expand_openapi_tokens(quote! {
		pub static FULL = {
			title: "Full",
			version: "3.0.3",
			terms_of_service: "https://example.com/tos",
			contact: { name: "Ops", email: "ops@example.com", url: "https://example.com" },
			license: { name: "Apache-2.0", url: "https://www.apache.org/licenses/LICENSE-2.0" },
			external_docs: { url: "https://example.com/docs", description: "Guide" },
			servers: [
				"http://device.local",
				{
					url: "https://{host}/api",
					variables: { "host": { default: "dev.local", enum: ["dev.local", "prod.local"] } },
				},
			],
			security_schemes: {
				"bearer": http { scheme: "bearer", bearer_format: "JWT" },
			},
			security: ["bearer"],
			paths: {
				"/ping" => {
					TRACE {
						security: [],
						responses: {
							default => ("Default"),
							"2XX" => ("Success"),
						},
					},
				},
			},
			extensions: { "x-firmware": "sdk-firmware" },
		};
	});
	assert!(ok.is_ok(), "unexpected error: {ok:?}");
}

#[test]
fn rejects_swagger_on_buffered_router_and_accepts_on_streaming_router() {
	expect_err(
		expand_router_tokens(quote! {
			router BadRouter for App {
				title: "D",
				version: "1",
				swagger: App::open_swagger,
				routes: {
					GET "/a" => App::h { summary: "ok" },
				},
			}
		}),
		"requires `streaming router`",
	);

	let ok = expand_router_tokens(quote! {
		streaming router GoodRouter for App {
			title: "D",
			version: "1",
			include_builtin_routes: true,
			swagger: App::open_swagger,
			routes: {
				GET "/a" => App::h { summary: "ok" },
			},
		}
	});
	assert!(ok.is_ok(), "unexpected error: {ok:?}");
}
