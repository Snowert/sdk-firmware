//! Compile-time proc macros for `sdk-firmware` OpenAPI 3.0.3 documentation.

mod components;
mod json;
mod router;
mod schema;
mod schema_derive;
mod spec;

#[cfg(test)]
mod tests;

use proc_macro::TokenStream;

/// Declares a compile-time static OpenAPI 3.0.3 specification (`OpenApiDoc`).
#[proc_macro]
pub fn openapi(input: TokenStream) -> TokenStream {
	spec::expand_openapi(input)
}

/// Declares a unified HTTP router and compile-time static OpenAPI 3.0.3
/// specification so routes and documentation cannot drift.
#[proc_macro]
pub fn openapi_router(input: TokenStream) -> TokenStream {
	router::expand_openapi_router(input)
}

/// Derives `sdk_firmware::net::http::openapi::OpenApiSchema` for a struct or
/// enum (unit-only, externally tagged, or internally tagged data enums).
#[proc_macro_derive(OpenApiSchema, attributes(openapi))]
pub fn derive_openapi_schema(input: TokenStream) -> TokenStream {
	schema_derive::expand_derive_schema(input)
}
