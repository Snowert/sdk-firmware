use super::{OpenApiDoc, OpenApiSchema, match_path_params, openapi};
use crate::net::http::{HEADER_OK_JSON, parse_request};
use std::{collections::BTreeSet, string::String, vec::Vec};

/// Zero-dependency RFC 8259 JSON DOM for strict OpenAPI 3.0.3 structural
/// validation and drift regression tests.
#[derive(Debug, PartialEq)]
enum JsonValue {
	Null,
	Bool(bool),
	Number(String),
	Str(String),
	Array(Vec<JsonValue>),
	Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
	fn as_str(&self) -> Option<&str> {
		match self {
			Self::Str(s) => Some(s.as_str()),
			_ => None,
		}
	}
	fn as_bool(&self) -> Option<bool> {
		match self {
			Self::Bool(b) => Some(*b),
			_ => None,
		}
	}
	fn as_array(&self) -> Option<&[JsonValue]> {
		match self {
			Self::Array(items) => Some(items.as_slice()),
			_ => None,
		}
	}
	fn as_object(&self) -> Option<&[(String, JsonValue)]> {
		match self {
			Self::Object(entries) => Some(entries.as_slice()),
			_ => None,
		}
	}
	fn get(&self, key: &str) -> Option<&JsonValue> {
		self.as_object()?
			.iter()
			.find(|(k, _)| k == key)
			.map(|(_, v)| v)
	}
}

fn parse_json(input: &str) -> JsonValue {
	struct Parser<'a> {
		bytes: &'a [u8],
		pos: usize,
	}
	impl<'a> Parser<'a> {
		fn skip_ws(&mut self) {
			while let Some(&b) = self.bytes.get(self.pos) {
				if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
					self.pos += 1;
				} else {
					break;
				}
			}
		}
		fn peek(&self) -> Option<u8> {
			self.bytes.get(self.pos).copied()
		}
		fn expect(&mut self, expected: u8) -> Result<(), &'static str> {
			if self.peek() == Some(expected) {
				self.pos += 1;
				Ok(())
			} else {
				Err("unexpected byte")
			}
		}
		fn parse_value(&mut self, depth: usize) -> Result<JsonValue, &'static str> {
			if depth > 64 {
				return Err("nesting too deep");
			}
			self.skip_ws();
			match self.peek() {
				Some(b'{') => self.parse_object(depth + 1),
				Some(b'[') => self.parse_array(depth + 1),
				Some(b'"') => self.parse_string().map(JsonValue::Str),
				Some(b't') => self.parse_lit(b"true", JsonValue::Bool(true)),
				Some(b'f') => self.parse_lit(b"false", JsonValue::Bool(false)),
				Some(b'n') => self.parse_lit(b"null", JsonValue::Null),
				Some(b'-' | b'0'..=b'9') => self.parse_number().map(JsonValue::Number),
				_ => Err("invalid JSON value"),
			}
		}
		fn parse_lit(&mut self, lit: &[u8], val: JsonValue) -> Result<JsonValue, &'static str> {
			if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
				self.pos += lit.len();
				Ok(val)
			} else {
				Err("invalid literal")
			}
		}
		fn parse_string(&mut self) -> Result<String, &'static str> {
			self.expect(b'"')?;
			let mut out = String::new();
			while let Some(&b) = self.bytes.get(self.pos) {
				self.pos += 1;
				match b {
					b'"' => return Ok(out),
					b'\\' => {
						let esc = *self.bytes.get(self.pos).ok_or("dangling escape")?;
						self.pos += 1;
						match esc {
							b'"' => out.push('"'),
							b'\\' => out.push('\\'),
							b'/' => out.push('/'),
							b'b' => out.push('\u{08}'),
							b'f' => out.push('\u{0C}'),
							b'n' => out.push('\n'),
							b'r' => out.push('\r'),
							b't' => out.push('\t'),
							b'u' => {
								let hex = self
									.bytes
									.get(self.pos..self.pos + 4)
									.ok_or("short unicode escape")?;
								let hex_str =
									core::str::from_utf8(hex).map_err(|_| "bad unicode escape")?;
								let code = u32::from_str_radix(hex_str, 16)
									.map_err(|_| "bad unicode escape")?;
								if let Some(ch) = char::from_u32(code) {
									out.push(ch);
								}
								self.pos += 4;
							}
							_ => return Err("bad escape char"),
						}
					}
					0..=0x1F => return Err("unescaped control char"),
					byte => {
						if byte < 0x80 {
							out.push(byte as char);
						} else {
							let start = self.pos - 1;
							while let Some(&nb) = self.bytes.get(self.pos) {
								if nb >= 0x80 && nb != b'"' && nb != b'\\' {
									self.pos += 1;
								} else {
									break;
								}
							}
							let s = core::str::from_utf8(&self.bytes[start..self.pos])
								.map_err(|_| "invalid utf-8 in JSON string")?;
							out.push_str(s);
						}
					}
				}
			}
			Err("unterminated string")
		}
		fn parse_number(&mut self) -> Result<String, &'static str> {
			let start = self.pos;
			if self.peek() == Some(b'-') {
				self.pos += 1;
			}
			match self.peek() {
				Some(b'0') => self.pos += 1,
				Some(b'1'..=b'9') => {
					while matches!(self.peek(), Some(b'0'..=b'9')) {
						self.pos += 1;
					}
				}
				_ => return Err("bad number"),
			}
			if self.peek() == Some(b'.') {
				self.pos += 1;
				if !matches!(self.peek(), Some(b'0'..=b'9')) {
					return Err("bad fraction");
				}
				while matches!(self.peek(), Some(b'0'..=b'9')) {
					self.pos += 1;
				}
			}
			if matches!(self.peek(), Some(b'e' | b'E')) {
				self.pos += 1;
				if matches!(self.peek(), Some(b'+' | b'-')) {
					self.pos += 1;
				}
				if !matches!(self.peek(), Some(b'0'..=b'9')) {
					return Err("bad exponent");
				}
				while matches!(self.peek(), Some(b'0'..=b'9')) {
					self.pos += 1;
				}
			}
			let s = core::str::from_utf8(&self.bytes[start..self.pos])
				.map_err(|_| "invalid number utf-8")?;
			Ok(String::from(s))
		}
		fn parse_array(&mut self, depth: usize) -> Result<JsonValue, &'static str> {
			self.expect(b'[')?;
			self.skip_ws();
			let mut items = Vec::new();
			if self.peek() == Some(b']') {
				self.pos += 1;
				return Ok(JsonValue::Array(items));
			}
			loop {
				items.push(self.parse_value(depth)?);
				self.skip_ws();
				match self.peek() {
					Some(b',') => self.pos += 1,
					Some(b']') => {
						self.pos += 1;
						return Ok(JsonValue::Array(items));
					}
					_ => return Err("expected , or ]"),
				}
			}
		}
		fn parse_object(&mut self, depth: usize) -> Result<JsonValue, &'static str> {
			self.expect(b'{')?;
			self.skip_ws();
			let mut entries = Vec::new();
			if self.peek() == Some(b'}') {
				self.pos += 1;
				return Ok(JsonValue::Object(entries));
			}
			loop {
				self.skip_ws();
				let key = self.parse_string()?;
				self.skip_ws();
				self.expect(b':')?;
				let val = self.parse_value(depth)?;
				entries.push((key, val));
				self.skip_ws();
				match self.peek() {
					Some(b',') => self.pos += 1,
					Some(b'}') => {
						self.pos += 1;
						return Ok(JsonValue::Object(entries));
					}
					_ => return Err("expected , or }"),
				}
			}
		}
	}
	let mut parser = Parser {
		bytes: input.as_bytes(),
		pos: 0,
	};
	let val = parser.parse_value(0);
	assert!(val.is_ok(), "invalid JSON: {input}");
	parser.skip_ws();
	assert_eq!(parser.pos, parser.bytes.len(), "trailing JSON: {input}");
	match val {
		Ok(v) => v,
		Err(_) => JsonValue::Null,
	}
}

#[cfg(feature = "net-http-server")]
fn assert_valid_json(input: &str) {
	let _ = parse_json(input);
}

fn extract_template_params(path: &str) -> BTreeSet<&str> {
	let mut out = BTreeSet::new();
	for seg in path.split('/') {
		if let Some(rest) = seg.strip_prefix('{')
			&& let Some(name) = rest.strip_suffix('}')
		{
			out.insert(name);
		}
	}
	out
}

fn is_valid_status_key(status: &str) -> bool {
	if status == "default" {
		return true;
	}
	if status.len() == 3 && matches!(status.as_bytes()[0], b'1'..=b'5') && &status[1..] == "XX" {
		return true;
	}
	status
		.parse::<u16>()
		.is_ok_and(|c| (100..=599).contains(&c))
}

fn assert_all_refs_resolve(root: &JsonValue, node: &JsonValue) {
	match node {
		JsonValue::Array(items) => {
			for item in items {
				assert_all_refs_resolve(root, item);
			}
		}
		JsonValue::Object(entries) => {
			for (k, v) in entries {
				if k == "$ref"
					&& let Some(ref_str) = v.as_str()
				{
					let rest = ref_str.strip_prefix("#/components/");
					assert!(rest.is_some(), "unexpected $ref format: {ref_str}");
					if let Some(tail) = rest {
						let parts: Vec<&str> = tail.split('/').collect();
						assert_eq!(parts.len(), 2, "invalid component $ref: {ref_str}");
						let target = root
							.get("components")
							.and_then(|c| c.get(parts[0]))
							.and_then(|s| s.get(parts[1]));
						assert!(target.is_some(), "dangling $ref: {ref_str}");
					}
				} else {
					assert_all_refs_resolve(root, v);
				}
			}
		}
		_ => {}
	}
}

fn assert_valid_security_reqs(doc: &JsonValue, reqs: &JsonValue) {
	let Some(arr) = reqs.as_array() else {
		assert!(false, "security must be an array");
		return;
	};
	for req in arr {
		let Some(obj) = req.as_object() else {
			assert!(false, "security requirement must be an object");
			return;
		};
		for (name, scopes) in obj {
			assert!(
				doc.get("components")
					.and_then(|c| c.get("securitySchemes"))
					.and_then(|s| s.get(name))
					.is_some(),
				"security scheme `{name}` missing from components.securitySchemes"
			);
			assert!(
				scopes.as_array().is_some(),
				"scopes for `{name}` must be array"
			);
		}
	}
}

fn assert_valid_openapi_3_0_3(input: &str) -> JsonValue {
	let doc = parse_json(input);
	assert_eq!(
		doc.get("openapi").and_then(JsonValue::as_str),
		Some("3.0.3")
	);
	let info = doc.get("info");
	assert!(
		info.and_then(|i| i.get("title"))
			.and_then(JsonValue::as_str)
			.is_some_and(|s| !s.is_empty()),
		"info.title missing"
	);
	assert!(
		info.and_then(|i| i.get("version"))
			.and_then(JsonValue::as_str)
			.is_some_and(|s| !s.is_empty()),
		"info.version missing"
	);

	if let Some(servers) = doc.get("servers").and_then(JsonValue::as_array) {
		for s in servers {
			assert!(
				s.get("url").and_then(JsonValue::as_str).is_some(),
				"server missing url"
			);
			if let Some(vars) = s.get("variables").and_then(JsonValue::as_object) {
				for (_, v) in vars {
					assert!(
						v.get("default").and_then(JsonValue::as_str).is_some(),
						"server variable missing default"
					);
				}
			}
		}
	}

	if let Some(schemes) = doc
		.get("components")
		.and_then(|c| c.get("securitySchemes"))
		.and_then(JsonValue::as_object)
	{
		for (name, scheme) in schemes {
			match scheme.get("type").and_then(JsonValue::as_str) {
				Some("http") => {
					assert!(
						scheme.get("scheme").is_some(),
						"http scheme `{name}` missing scheme"
					);
				}
				Some("apiKey") => {
					assert!(scheme.get("name").is_some(), "apiKey `{name}` missing name");
					assert!(scheme.get("in").is_some(), "apiKey `{name}` missing in");
				}
				Some("oauth2") => {
					assert!(
						scheme.get("flows").is_some(),
						"oauth2 `{name}` missing flows"
					);
				}
				Some("openIdConnect") => {
					assert!(
						scheme.get("openIdConnectUrl").is_some(),
						"openIdConnect `{name}` missing openIdConnectUrl"
					);
				}
				other => assert!(false, "invalid securityScheme type for `{name}`: {other:?}"),
			}
		}
	}

	if let Some(sec) = doc.get("security") {
		assert_valid_security_reqs(&doc, sec);
	}

	let mut op_ids = BTreeSet::new();
	if let Some(paths) = doc.get("paths").and_then(JsonValue::as_object) {
		for (path_key, item) in paths {
			assert!(
				path_key.starts_with('/'),
				"path must start with /: {path_key}"
			);
			let tpl_params = extract_template_params(path_key);
			let Some(item_entries) = item.as_object() else {
				continue;
			};
			for (k, v) in item_entries {
				if k == "parameters"
					&& let Some(params) = v.as_array()
				{
					for p in params {
						assert_valid_param(p, &tpl_params, path_key);
					}
					continue;
				}
				if !matches!(
					k.as_str(),
					"get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "trace"
				) {
					continue;
				}
				if let Some(oid) = v.get("operationId").and_then(JsonValue::as_str) {
					assert!(op_ids.insert(oid), "duplicate operationId `{oid}`");
				}
				if let Some(sec) = v.get("security") {
					assert_valid_security_reqs(&doc, sec);
				}
				if let Some(params) = v.get("parameters").and_then(JsonValue::as_array) {
					for p in params {
						assert_valid_param(p, &tpl_params, path_key);
					}
				}
				let responses = v.get("responses").and_then(JsonValue::as_object);
				assert!(
					responses.is_some_and(|r| !r.is_empty()),
					"operation `{k} {path_key}` must define non-empty responses"
				);
				if let Some(resps) = responses {
					for (status, resp) in resps {
						assert!(
							is_valid_status_key(status),
							"invalid status key `{status}` on `{k} {path_key}`"
						);
						if resp.get("$ref").is_none() {
							assert!(
								resp.get("description")
									.and_then(JsonValue::as_str)
									.is_some(),
								"response `{status}` on `{k} {path_key}` missing description"
							);
						}
					}
				}
			}
		}
	}

	assert_all_refs_resolve(&doc, &doc);
	doc
}

fn assert_valid_param(p: &JsonValue, tpl_params: &BTreeSet<&str>, path_key: &str) {
	if p.get("$ref").is_some() {
		return;
	}
	if p.get("in").and_then(JsonValue::as_str) == Some("path") {
		assert_eq!(
			p.get("required").and_then(JsonValue::as_bool),
			Some(true),
			"path param on `{path_key}` must have required=true"
		);
		if let Some(name) = p.get("name").and_then(JsonValue::as_str) {
			assert!(
				tpl_params.contains(name),
				"path param `{name}` missing from `{path_key}`"
			);
		}
	}
}

/// Operating mode for an LED channel.
#[allow(dead_code)]
#[derive(OpenApiSchema)]
#[openapi(rename_all = "lowercase", description = "LED effect mode")]
enum LedMode {
	Solid,
	#[openapi(rename = "pulse_slow")]
	Pulse,
	Off,
}

/// State of a single LED channel.
#[allow(dead_code)]
#[derive(OpenApiSchema)]
#[openapi(description = "Current LED channel state")]
struct LedState {
	/// Zero-based channel index.
	#[openapi(max = 7, example = 0)]
	channel: u8,
	/// Brightness percentage.
	#[openapi(min = 0, max = 100)]
	brightness: u8,
	/// Optional human-readable label.
	label: Option<heapless::String<32>>,
	/// Active effect mode.
	mode: LedMode,
	/// Optional RGB values.
	rgb: heapless::Vec<u8, 3>,
	/// Signed temperature offset.
	#[openapi(min = -20, max = 50)]
	offset: i8,
	#[openapi(skip)]
	_internal: bool,
}

/// Externally tagged telemetry event enum.
#[allow(dead_code)]
#[derive(OpenApiSchema)]
enum ExternallyTaggedEvent {
	Heartbeat,
	Level(u8),
	Error {
		code: u16,
		msg: heapless::String<16>,
	},
}

/// Internally tagged control command enum.
#[allow(dead_code)]
#[derive(OpenApiSchema)]
#[openapi(tag = "kind", rename_all = "snake_case")]
enum InternallyTaggedCommand {
	Ping,
	SetBrightness {
		#[openapi(min = 0, max = 100, default = 50)]
		value: u8,
	},
}

openapi! {
	static MINIMAL_DOC = {
		title: "Minimal",
		version: "0.1.0",
	};
}

openapi! {
	static MINIMAL_DOC_DUP = {
		title: "Minimal",
		version: "0.1.0",
	};
}

openapi! {
	static BUILTIN_ROUTES_DOC = {
		title: "Built-in Routes",
		version: "1.0.0",
		include_builtin_routes: true,
	};
}

openapi! {
	static FULL_DOC = {
		title: "Device \"Control\" API",
		version: "1.2.3",
		description: "Line1\nLine2\\end",
		spec_path: "/api/spec.json",
		docs_path: "/api/docs",
		tags: [
			("led", "LED control"),
			("system"),
		],
		schemas: [LedMode, LedState],
		paths: {
			"/led/{channel}" => {
				GET {
					tags: ["led"],
					summary: "Read LED state",
					description: "Returns current state for one channel",
					operation_id: "getLed",
					params: {
						path "channel": integer(min: 0, max: 7) required "Channel index",
						query "verbose": boolean "Include extra details",
						header "X-Client": string "Caller id",
					},
					responses: {
						200 => ("LED state", "application/json", schema: LedState),
						404 => ("Unknown channel"),
					},
				},
				POST {
					tags: ["led"],
					summary: "Update LED state",
					deprecated: true,
					request_body: (
						"application/json",
						required: true,
						description: "New LED state",
						schema: {
							"color": string(format: "hex", example: "#FF00AA", min_length: 7, max_length: 7) required "Hex color",
							"mode": string(enum: ["solid", "pulse"]) "Effect mode",
							"tags": [string],
							"state": LedState "Nested ref",
						}
					),
					responses: {
						200 => ("Updated", "application/json", schema: LedState),
					},
				},
			},
			"/status" => {
				GET {
					tags: ["system"],
					summary: "Health check",
				},
			},
		},
	};
}

openapi! {
	static FULL_OAS3_DOC = {
		title: "Full OAS 3.0.3 API",
		version: "3.0.3",
		description: "Exercises every OpenAPI 3.0.3 section",
		terms_of_service: "https://example.com/tos",
		contact: {
			name: "Firmware Team",
			url: "https://example.com",
			email: "fw@example.com",
			extensions: { "x-team": "embedded" },
		},
		license: {
			name: "Apache-2.0",
			url: "https://www.apache.org/licenses/LICENSE-2.0",
		},
		info_extensions: { "x-api-tier": "device" },
		external_docs: {
			url: "https://example.com/docs",
			description: "Reference manual",
		},
		servers: [
			"http://device",
			{
				url: "https://{host}:{port}/api",
				description: "Configurable endpoint",
				variables: {
					"host": { default: "esp32", description: "Hostname" },
					"port": { default: "80", enum: ["80", "8080"] },
				},
			},
		],
		tags: [
			{
				name: "control",
				description: "Control endpoints",
				external_docs: { url: "https://example.com/control" },
				extensions: { "x-order": 1 },
			},
		],
		security: [
			"bearerAuth",
			{ "apiKey": [], "oauth2": ["read"] },
		],
		schemas: [LedMode, LedState, ExternallyTaggedEvent, InternallyTaggedCommand],
		components: {
			security_schemes: {
				"bearerAuth": http { scheme: "bearer", bearer_format: "JWT", description: "Device JWT" },
				"apiKey": api_key { name: "X-API-Key", in: header },
				"oauth2": oauth2 {
					flows: {
						client_credentials: {
							token_url: "https://auth.example.com/token",
							scopes: { "read": "Read device", "write": "Control device" },
						},
					},
				},
				"oidc": open_id_connect { url: "https://auth.example.com/.well-known/openid-configuration" },
			},
			schemas: {
				"MetaMap": map(string(nullable: true, pattern: "^[a-z0-9_]+$"), min_properties: 0, max_properties: 16),
				"StrictObj": object({
					"id": integer(min: 1, exclusive_min: true, max: 100, exclusive_max: false, multiple_of: 2, default: 2, read_only: true) required,
					"secret": string(write_only: true, nullable: true, deprecated: true),
					additional_properties: false,
				}),
				"AnyEvent": one_of(
					[ExternallyTaggedEvent, ref_schema("StrictObj")],
					discriminator: ("type", { "strict" => ref_schema("StrictObj") }),
				),
				"AnyValue": any_of([string, integer]),
				"Combined": all_of([ref_schema("StrictObj"), map(integer)]),
				"NonBool": not(boolean),
				"Tags": array(string, min_items: 1, max_items: 8, unique_items: true, nullable: false),
			},
			parameters: {
				"SessionCookie": cookie "sid": {
					schema: string,
					required: false,
					deprecated: false,
					allow_empty_value: false,
					allow_reserved: false,
					style: "form",
					explode: true,
					description: "Session cookie",
					example: "abc123",
				},
			},
			headers: {
				"X-Request-Id": {
					description: "Correlation id",
					schema: string(format: "uuid"),
				},
			},
			examples: {
				"OkSample": {
					summary: "Sample payload",
					value: { "ok": true, "count": 3, "note": null },
				},
			},
			request_bodies: {
				"ControlBody": {
					required: true,
					description: "JSON or form payload",
					content: {
						"application/json" => {
							schema: InternallyTaggedCommand,
							examples: { "sample": ref "OkSample" },
						},
						"application/x-www-form-urlencoded" => {
							schema: { "cmd": string required },
							encoding: {
								"cmd": { content_type: "text/plain", style: "form", explode: true },
							},
						},
					},
				},
			},
			links: {
				"GetSelf": {
					operation_id: "getControl",
					parameters: { "id": "$response.body#/id" },
					description: "Fetch created resource",
				},
			},
			responses: {
				"NotFound": {
					description: "Resource not found",
					headers: { "X-Request-Id": ref "X-Request-Id" },
				},
			},
			callbacks: {
				"OnEvent": {
					"{$request.body#/callbackUrl}" => {
						POST {
							request_body: ("application/json", schema: ExternallyTaggedEvent),
							responses: { 200 => ("Accepted") },
						},
					},
				},
			},
			extensions: { "x-components": true },
		},
		paths: {
			"/control/{id}" => {
				summary: "Control path",
				description: "Shared path-item description",
				servers: ["http://control"],
				params: {
					path "id": integer(min: 1) required "Target id",
					ref "SessionCookie",
				},
				GET {
					tags: ["control"],
					operation_id: "getControl",
					external_docs: { url: "https://example.com/get-control" },
					responses: {
						200 => {
							description: "Control state",
							headers: { "X-Request-Id": ref "X-Request-Id" },
							content: {
								"application/json" => {
									schema: ref_schema("StrictObj"),
									example: { "id": 2 },
								},
							},
							links: { "self": ref "GetSelf" },
						},
						404 => ref "NotFound",
						"5XX" => ("Server error"),
						default => ("Fallback error"),
					},
				},
				POST {
					tags: ["control"],
					operation_id: "postControl",
					security: [],
					request_body: ref "ControlBody",
					callbacks: { "onEvent": ref "OnEvent" },
					responses: { 201 => ("Created") },
				},
				TRACE {
					tags: ["control"],
					operation_id: "traceControl",
					responses: { 200 => ("Echoed") },
				},
			},
		},
		extensions: { "x-sdk": "sdk-firmware" },
	};
}

#[test]
fn minimal_openapi_doc_matches_golden_snapshot_and_is_deterministic() {
	const BYTES: &'static [u8] = MINIMAL_DOC.spec_bytes();
	assert_eq!(BYTES, MINIMAL_DOC_DUP.spec_bytes());
	let json = core::str::from_utf8(BYTES).unwrap_or("");
	assert_eq!(
		json,
		"{\"openapi\":\"3.0.3\",\"info\":{\"title\":\"Minimal\",\"version\":\"0.1.0\"},\"paths\":{}}"
	);
	let _ = assert_valid_openapi_3_0_3(json);
	assert_eq!(MINIMAL_DOC.spec_path(), "/openapi.json");
	assert_eq!(MINIMAL_DOC.docs_path(), "/docs");
}

#[test]
fn derived_schemas_match_golden_snapshots() {
	assert_eq!(LedMode::SCHEMA_NAME, "LedMode");
	assert_eq!(
		LedMode::SCHEMA_JSON,
		"{\"type\":\"string\",\"description\":\"LED effect mode\",\"enum\":[\"solid\",\"pulse_slow\",\"off\"]}"
	);

	assert_eq!(LedState::SCHEMA_NAME, "LedState");
	assert_eq!(
		LedState::SCHEMA_JSON,
		"{\"type\":\"object\",\"description\":\"Current LED channel state\",\"properties\":{\"channel\":{\"type\":\"integer\",\"description\":\"Zero-based channel index.\",\"minimum\":0,\"maximum\":7,\"example\":0},\"brightness\":{\"type\":\"integer\",\"description\":\"Brightness percentage.\",\"minimum\":0,\"maximum\":100},\"label\":{\"type\":\"string\",\"description\":\"Optional human-readable label.\",\"maxLength\":32},\"mode\":{\"description\":\"Active effect mode.\",\"allOf\":[{\"$ref\":\"#/components/schemas/LedMode\"}]},\"rgb\":{\"type\":\"array\",\"description\":\"Optional RGB values.\",\"maxItems\":3,\"items\":{\"type\":\"integer\",\"minimum\":0}},\"offset\":{\"type\":\"integer\",\"description\":\"Signed temperature offset.\",\"minimum\":-20,\"maximum\":50}},\"required\":[\"channel\",\"brightness\",\"mode\",\"rgb\",\"offset\"]}"
	);

	assert_eq!(
		ExternallyTaggedEvent::SCHEMA_JSON,
		"{\"oneOf\":[{\"type\":\"string\",\"enum\":[\"Heartbeat\"]},{\"type\":\"object\",\"properties\":{\"Level\":{\"type\":\"integer\",\"minimum\":0}},\"required\":[\"Level\"]},{\"type\":\"object\",\"properties\":{\"Error\":{\"type\":\"object\",\"properties\":{\"code\":{\"type\":\"integer\",\"minimum\":0},\"msg\":{\"type\":\"string\",\"maxLength\":16}},\"required\":[\"code\",\"msg\"]}},\"required\":[\"Error\"]}],\"description\":\"Externally tagged telemetry event enum.\"}"
	);

	assert_eq!(
		InternallyTaggedCommand::SCHEMA_JSON,
		"{\"oneOf\":[{\"type\":\"object\",\"properties\":{\"kind\":{\"type\":\"string\",\"enum\":[\"ping\"]}},\"required\":[\"kind\"]},{\"type\":\"object\",\"properties\":{\"kind\":{\"type\":\"string\",\"enum\":[\"set_brightness\"]},\"value\":{\"type\":\"integer\",\"minimum\":0,\"maximum\":100,\"default\":50}},\"required\":[\"kind\",\"value\"]}],\"discriminator\":{\"propertyName\":\"kind\"},\"description\":\"Internally tagged control command enum.\"}"
	);

	let _ = assert_valid_openapi_3_0_3(FULL_DOC.spec_str());
}

#[test]
fn include_builtin_routes_documents_openapi_and_swagger_endpoints() {
	let doc = assert_valid_openapi_3_0_3(BUILTIN_ROUTES_DOC.spec_str());
	let paths = doc.get("paths");
	assert!(
		paths
			.and_then(|p| p.get("/openapi.json"))
			.and_then(|i| i.get("get"))
			.is_some(),
		"missing built-in GET /openapi.json"
	);
	assert!(
		paths
			.and_then(|p| p.get("/docs"))
			.and_then(|i| i.get("get"))
			.is_some(),
		"missing built-in GET /docs"
	);
}

#[test]
fn full_openapi_3_0_3_spec_covers_all_sections_and_validates() {
	let doc = assert_valid_openapi_3_0_3(FULL_OAS3_DOC.spec_str());
	assert!(doc.get("info").and_then(|i| i.get("contact")).is_some());
	assert!(doc.get("info").and_then(|i| i.get("license")).is_some());
	assert!(
		doc.get("info")
			.and_then(|i| i.get("termsOfService"))
			.is_some()
	);
	assert!(doc.get("info").and_then(|i| i.get("x-api-tier")).is_some());
	assert!(doc.get("externalDocs").is_some());
	assert_eq!(
		doc.get("servers")
			.and_then(JsonValue::as_array)
			.map(<[JsonValue]>::len),
		Some(2)
	);
	assert!(doc.get("security").is_some());
	assert_eq!(
		doc.get("x-sdk").and_then(JsonValue::as_str),
		Some("sdk-firmware")
	);

	let components = doc.get("components");
	for section in [
		"schemas",
		"securitySchemes",
		"parameters",
		"headers",
		"examples",
		"requestBodies",
		"links",
		"responses",
		"callbacks",
	] {
		assert!(
			components.and_then(|c| c.get(section)).is_some(),
			"missing components.{section}"
		);
	}

	let path_item = doc.get("paths").and_then(|p| p.get("/control/{id}"));
	assert!(path_item.and_then(|p| p.get("get")).is_some());
	assert!(path_item.and_then(|p| p.get("post")).is_some());
	assert!(path_item.and_then(|p| p.get("trace")).is_some());
	assert_eq!(
		path_item
			.and_then(|p| p.get("post"))
			.and_then(|o| o.get("security"))
			.and_then(JsonValue::as_array)
			.map(<[JsonValue]>::len),
		Some(0)
	);
}

#[test]
fn path_param_matcher_extracts_segments_and_rejects_mismatches() {
	assert_eq!(match_path_params::<0>("/health", "/health"), Some([]));
	assert_eq!(
		match_path_params::<1>("/led/3", "/led/{channel}"),
		Some(["3"])
	);
	assert_eq!(
		match_path_params::<2>("/led/3/mode/fast", "/led/{channel}/mode/{name}"),
		Some(["3", "fast"])
	);
	assert_eq!(match_path_params::<1>("/led/", "/led/{channel}"), None);
	assert_eq!(match_path_params::<1>("/led/3/x", "/led/{channel}"), None);
	assert_eq!(match_path_params::<1>("/other/3", "/led/{channel}"), None);
	assert_eq!(match_path_params::<0>("/led/3", "/led/{channel}"), None);
	assert_eq!(match_path_params::<2>("/led/3", "/led/{channel}"), None);
}

#[test]
fn openapi_doc_matches_spec_and_swagger_routes() {
	let get_spec = parse_request(b"GET /openapi.json HTTP/1.1\r\nHost: d\r\n\r\n");
	assert!(get_spec.is_ok());
	if let Ok(req) = get_spec {
		assert_eq!(
			MINIMAL_DOC.match_request(&req),
			Some((HEADER_OK_JSON, MINIMAL_DOC.spec_bytes()))
		);
	}

	let post_spec = parse_request(b"POST /openapi.json HTTP/1.1\r\nHost: d\r\n\r\n");
	assert!(post_spec.is_ok());
	if let Ok(req) = post_spec {
		assert_eq!(MINIMAL_DOC.match_request(&req), None);
	}

	let get_docs = parse_request(b"GET /docs HTTP/1.1\r\nHost: d\r\n\r\n");
	let get_docs_slash = parse_request(b"GET /docs/ HTTP/1.1\r\nHost: d\r\n\r\n");
	let get_docs_spec = parse_request(b"GET /docs/openapi.json HTTP/1.1\r\nHost: d\r\n\r\n");
	assert!(get_docs.is_ok() && get_docs_slash.is_ok() && get_docs_spec.is_ok());
	if let (Ok(r1), Ok(r2), Ok(r3)) = (get_docs, get_docs_slash, get_docs_spec) {
		assert_eq!(MINIMAL_DOC.match_request(&r1), None);
		assert_eq!(MINIMAL_DOC.match_request(&r2), None);
		assert_eq!(
			MINIMAL_DOC.match_request(&r3),
			Some((HEADER_OK_JSON, MINIMAL_DOC.spec_bytes()))
		);
	}

	let custom = OpenApiDoc::new_static(b"{}", "/api/spec.json", "/api/docs");
	let custom_spec = parse_request(b"GET /api/spec.json HTTP/1.1\r\nHost: d\r\n\r\n");
	let custom_docs = parse_request(b"GET /api/docs HTTP/1.1\r\nHost: d\r\n\r\n");
	let custom_docs_spec = parse_request(b"GET /api/docs/openapi.json HTTP/1.1\r\nHost: d\r\n\r\n");
	if let (Ok(a), Ok(b), Ok(c)) = (custom_spec, custom_docs, custom_docs_spec) {
		assert_eq!(
			custom.match_request(&a),
			Some((HEADER_OK_JSON, b"{}" as &[u8]))
		);
		assert_eq!(custom.match_request(&b), None);
		assert_eq!(
			custom.match_request(&c),
			Some((HEADER_OK_JSON, b"{}" as &[u8]))
		);
	}
}

#[cfg(feature = "net-http-swagger")]
mod swagger_awbp_tests {
	use super::MINIMAL_DOC;
	#[cfg(feature = "net-http-server")]
	use crate::net::http::openapi::{SwaggerAssets, openapi_router};
	#[cfg(feature = "net-http-server")]
	use crate::net::http::server::{ResponseSender, StreamingHandler};
	#[cfg(feature = "net-http-assets-brotli")]
	use crate::net::http::{HEADER_OK_CSS_BR, HEADER_OK_HTML_BR, HEADER_OK_JS_BR};
	#[cfg(feature = "net-http-assets-gzip")]
	use crate::net::http::{HEADER_OK_CSS_GZIP, HEADER_OK_HTML_GZIP, HEADER_OK_JS_GZIP};
	#[cfg(feature = "net-http-server")]
	use crate::net::http::{HEADER_OK_TEXT, ParsedRequest};
	use crate::net::http::{
		openapi::{
			is_swagger_asset_request, resolve_swagger_asset_path, swagger_redirect_location,
		},
		parse_request,
		web_assets::{
			ENTRY_SIZE, HEADER_SIZE, MAGIC, MAX_ROUTE_LEN, VERSION, WebAssetError, WebAssetReader,
			WebContentType, WebEncoding,
		},
	};
	use std::vec::Vec;

	struct SliceReader<'a>(&'a [u8]);

	impl WebAssetReader for SliceReader<'_> {
		fn capacity(&self) -> usize {
			self.0.len()
		}

		fn read_into(&mut self, offset: u32, destination: &mut [u8]) -> Result<(), WebAssetError> {
			let start = offset as usize;
			let end = start
				.checked_add(destination.len())
				.ok_or(WebAssetError::Storage)?;
			if end > self.0.len() {
				return Err(WebAssetError::Storage);
			}
			destination.copy_from_slice(&self.0[start..end]);
			Ok(())
		}
	}

	fn build_pack(entries: &[(&str, WebContentType, WebEncoding, &[u8])]) -> Vec<u8> {
		let table_end = HEADER_SIZE + entries.len() * ENTRY_SIZE;
		let paths_len: usize = entries.iter().map(|(p, _, _, _)| p.len()).sum();
		let mut out = Vec::new();
		out.extend_from_slice(&MAGIC);
		out.extend_from_slice(&VERSION.to_le_bytes());
		out.extend_from_slice(&(entries.len() as u16).to_le_bytes());

		let mut path_cursor = table_end as u32;
		let mut data_cursor = (table_end + paths_len) as u32;
		for (path, ct, enc, data) in entries {
			out.extend_from_slice(&path_cursor.to_le_bytes());
			out.extend_from_slice(&(path.len() as u16).to_le_bytes());
			out.push(*ct as u8);
			out.push(*enc as u8);
			out.extend_from_slice(&data_cursor.to_le_bytes());
			out.extend_from_slice(&(data.len() as u32).to_le_bytes());
			out.extend_from_slice(&0x1234_5678_u32.to_le_bytes());
			path_cursor += path.len() as u32;
			data_cursor += data.len() as u32;
		}
		for (path, _, _, _) in entries {
			out.extend_from_slice(path.as_bytes());
		}
		for (_, _, _, data) in entries {
			out.extend_from_slice(data);
		}
		out
	}

	#[test]
	fn redirect_and_asset_path_resolution_handle_root_and_prefixed_docs() {
		assert_eq!(swagger_redirect_location("/docs", "/docs"), Some("/docs"));
		assert_eq!(swagger_redirect_location("/docs", "/docs/"), Some("/docs"));
		assert_eq!(swagger_redirect_location("/docs/", "/docs"), None);
		assert_eq!(swagger_redirect_location("/", "/"), None);

		let mut buf = heapless::String::<MAX_ROUTE_LEN>::new();
		assert_eq!(
			resolve_swagger_asset_path("/docs/", "/docs", &mut buf),
			Some("/docs/index.html")
		);
		assert_eq!(
			resolve_swagger_asset_path("/docs/swagger-ui.css", "/docs", &mut buf),
			Some("/docs/swagger-ui.css")
		);
		assert_eq!(
			resolve_swagger_asset_path("/api/led", "/docs", &mut buf),
			None
		);
		assert_eq!(resolve_swagger_asset_path("/", "/", &mut buf), Some("/"));
		assert_eq!(
			resolve_swagger_asset_path("/swagger-ui-bundle.js", "/", &mut buf),
			Some("/swagger-ui-bundle.js")
		);
		assert_eq!(resolve_swagger_asset_path("/other.js", "/", &mut buf), None);
	}

	#[cfg(feature = "net-http-assets-brotli")]
	#[test]
	fn finds_brotli_swagger_assets_dynamically_from_awbp_pack() {
		let pack = build_pack(&[
			(
				"/docs/index.html",
				WebContentType::Html,
				WebEncoding::Brotli,
				b"html",
			),
			(
				"/docs/swagger-ui.css",
				WebContentType::Css,
				WebEncoding::Brotli,
				b"css",
			),
			(
				"/docs/swagger-ui-bundle.js",
				WebContentType::Js,
				WebEncoding::Brotli,
				b"js",
			),
		]);
		let mut reader = SliceReader(&pack);

		if let Ok(req) = parse_request(b"GET /docs/ HTTP/1.1\r\nHost: d\r\n\r\n") {
			let entry = MINIMAL_DOC.find_swagger_asset(&mut reader, &req);
			assert!(matches!(entry, Some(Ok(e)) if e.http_header() == HEADER_OK_HTML_BR));
		}
		if let Ok(req) = parse_request(b"GET /docs/swagger-ui.css HTTP/1.1\r\nHost: d\r\n\r\n") {
			let entry = MINIMAL_DOC.find_swagger_asset(&mut reader, &req);
			assert!(matches!(entry, Some(Ok(e)) if e.http_header() == HEADER_OK_CSS_BR));
		}
		if let Ok(req) =
			parse_request(b"GET /docs/swagger-ui-bundle.js HTTP/1.1\r\nHost: d\r\n\r\n")
		{
			let entry = MINIMAL_DOC.find_swagger_asset(&mut reader, &req);
			assert!(matches!(entry, Some(Ok(e)) if e.http_header() == HEADER_OK_JS_BR));
		}
		if let Ok(req) = parse_request(b"GET /docs/missing.js HTTP/1.1\r\nHost: d\r\n\r\n") {
			assert_eq!(
				MINIMAL_DOC.find_swagger_asset(&mut reader, &req),
				Some(Err(WebAssetError::NotFound))
			);
		}
		if let Ok(req) = parse_request(b"GET /api/led HTTP/1.1\r\nHost: d\r\n\r\n") {
			assert_eq!(MINIMAL_DOC.find_swagger_asset(&mut reader, &req), None);
		}
	}

	#[cfg(feature = "net-http-assets-gzip")]
	#[test]
	fn finds_gzip_swagger_assets_dynamically_from_awbp_pack() {
		let pack = build_pack(&[
			(
				"/docs/index.html",
				WebContentType::Html,
				WebEncoding::Gzip,
				b"html",
			),
			(
				"/docs/swagger-ui.css",
				WebContentType::Css,
				WebEncoding::Gzip,
				b"css",
			),
			(
				"/docs/swagger-ui-bundle.js",
				WebContentType::Js,
				WebEncoding::Gzip,
				b"js",
			),
		]);
		let mut reader = SliceReader(&pack);

		if let Ok(req) = parse_request(b"GET /docs/ HTTP/1.1\r\nHost: d\r\n\r\n") {
			let entry = MINIMAL_DOC.find_swagger_asset(&mut reader, &req);
			assert!(matches!(entry, Some(Ok(e)) if e.http_header() == HEADER_OK_HTML_GZIP));
		}
		if let Ok(req) = parse_request(b"GET /docs/swagger-ui.css HTTP/1.1\r\nHost: d\r\n\r\n") {
			let entry = MINIMAL_DOC.find_swagger_asset(&mut reader, &req);
			assert!(matches!(entry, Some(Ok(e)) if e.http_header() == HEADER_OK_CSS_GZIP));
		}
		if let Ok(req) =
			parse_request(b"GET /docs/swagger-ui-bundle.js HTTP/1.1\r\nHost: d\r\n\r\n")
		{
			let entry = MINIMAL_DOC.find_swagger_asset(&mut reader, &req);
			assert!(matches!(entry, Some(Ok(e)) if e.http_header() == HEADER_OK_JS_GZIP));
		}
		if let Ok(req) = parse_request(b"GET /docs/missing.js HTTP/1.1\r\nHost: d\r\n\r\n") {
			assert_eq!(
				MINIMAL_DOC.find_swagger_asset(&mut reader, &req),
				Some(Err(WebAssetError::NotFound))
			);
		}
		if let Ok(req) = parse_request(b"GET /api/led HTTP/1.1\r\nHost: d\r\n\r\n") {
			assert_eq!(MINIMAL_DOC.find_swagger_asset(&mut reader, &req), None);
		}
	}

	#[test]
	fn is_swagger_asset_request_excludes_spec_and_redirect_paths() {
		assert!(is_swagger_asset_request("/docs/", "/docs"));
		assert!(is_swagger_asset_request("/docs/swagger-ui.css", "/docs"));
		assert!(is_swagger_asset_request(
			"/docs/swagger-ui-bundle.js",
			"/docs"
		));
		assert!(!is_swagger_asset_request("/docs", "/docs"));
		assert!(!is_swagger_asset_request("/docs/openapi.json", "/docs"));
		assert!(!is_swagger_asset_request("/openapi.json", "/docs"));
		assert!(!is_swagger_asset_request("/api/led", "/docs"));
		assert!(is_swagger_asset_request("/", "/"));
		assert!(is_swagger_asset_request("/swagger-ui.css", "/"));
		assert!(!is_swagger_asset_request("/openapi.json", "/"));
		assert!(!is_swagger_asset_request("/api/led", "/"));
	}

	#[cfg(feature = "net-http-server")]
	#[test]
	fn built_in_swagger_wrapper_and_router_compile() {
		struct DummySwaggerApp;

		impl DummySwaggerApp {
			fn open_swagger_reader(&mut self) -> Option<SliceReader<'static>> {
				Some(SliceReader(&[]))
			}

			async fn ping<'a, 'sock>(
				&'a mut self,
				_req: ParsedRequest<'a>,
				_buf: &'a mut [u8],
				sender: ResponseSender<'a, 'sock>,
			) where
				'sock: 'a,
			{
				let _ = sender.send(HEADER_OK_TEXT, b"pong").await;
			}
		}

		impl StreamingHandler for DummySwaggerApp {
			async fn handle<'a, 'sock>(
				&'a mut self,
				req: ParsedRequest<'a>,
				buf: &'a mut [u8],
				sender: ResponseSender<'a, 'sock>,
			) where
				'sock: 'a,
			{
				self.ping(req, buf, sender).await;
			}
		}

		impl SwaggerAssets for DummySwaggerApp {
			type Reader<'r>
				= SliceReader<'static>
			where
				Self: 'r;

			fn open_swagger_reader(&mut self) -> Option<Self::Reader<'_>> {
				DummySwaggerApp::open_swagger_reader(self)
			}
		}

		openapi_router! {
			streaming router BuiltInSwaggerRouter for DummySwaggerApp {
				title: "Built-in Swagger API",
				version: "1.0.0",
				include_builtin_routes: true,
				swagger: DummySwaggerApp::open_swagger_reader,
				routes: {
					GET "/ping" => DummySwaggerApp::ping {
						summary: "Ping",
						responses: { 200 => ("Pong", "text/plain") },
					},
				},
			}
		}

		let wrapped = MINIMAL_DOC.wrap_streaming_with_swagger(DummySwaggerApp);
		assert_eq!(wrapped.doc().spec_path(), "/openapi.json");
		let _ = wrapped.inner();
		let _ = wrapped.into_inner();

		let doc = super::assert_valid_openapi_3_0_3(BuiltInSwaggerRouter::OPENAPI.spec_str());
		assert!(
			doc.get("paths")
				.and_then(|p| p.get("/openapi.json"))
				.is_some()
		);
		assert!(doc.get("paths").and_then(|p| p.get("/docs")).is_some());
		assert!(doc.get("paths").and_then(|p| p.get("/ping")).is_some());
	}
}

#[cfg(feature = "net-http-server")]
mod router_tests {
	use super::{LedState, assert_valid_json, assert_valid_openapi_3_0_3};
	use crate::net::http::{
		HEADER_OK_JSON, HEADER_OK_TEXT, ParsedRequest,
		openapi::openapi_router,
		parse_request,
		server::{Handler, Response},
	};
	use core::{
		fmt::Write as _,
		future::Future,
		pin::pin,
		task::{Context, Poll, Waker},
	};

	fn poll_ready<F: Future>(future: F) -> F::Output {
		let waker = Waker::noop();
		let mut cx = Context::from_waker(waker);
		let mut pinned = pin!(future);
		match pinned.as_mut().poll(&mut cx) {
			Poll::Ready(output) => output,
			Poll::Pending => unreachable!("test handler future unexpectedly pending"),
		}
	}

	struct TestApp {
		calls: usize,
	}

	impl TestApp {
		async fn health<'a>(
			&'a mut self,
			_req: ParsedRequest<'a>,
			_buf: &'a mut [u8],
		) -> Response<'a> {
			self.calls += 1;
			Response {
				header: HEADER_OK_TEXT,
				body: b"ok",
			}
		}

		async fn get_led<'a>(
			&'a mut self,
			_req: ParsedRequest<'a>,
			buf: &'a mut [u8],
			channel: &'a str,
		) -> Response<'a> {
			self.calls += 1;
			let bytes = channel.as_bytes();
			let len = bytes.len().min(buf.len());
			buf[..len].copy_from_slice(&bytes[..len]);
			Response {
				header: HEADER_OK_TEXT,
				body: &buf[..len],
			}
		}

		async fn set_led<'a>(
			&'a mut self,
			_req: ParsedRequest<'a>,
			_buf: &'a mut [u8],
			_channel: &'a str,
		) -> Response<'a> {
			self.calls += 1;
			Response {
				header: HEADER_OK_JSON,
				body: b"{\"updated\":true}",
			}
		}

		async fn fallback<'a>(
			&'a mut self,
			_req: ParsedRequest<'a>,
			_buf: &'a mut [u8],
		) -> Response<'a> {
			Response {
				header: HEADER_OK_TEXT,
				body: b"fallback",
			}
		}
	}

	openapi_router! {
		router TestRouter for TestApp {
			title: "Router API",
			version: "2.0.0",
			tags: [("led", "LED endpoints")],
			schemas: [super::LedMode],
			routes: {
				GET "/health" => TestApp::health {
					summary: "Health",
					responses: { 200 => ("OK", "text/plain") },
				},
				GET "/led/{channel}" => TestApp::get_led {
					tags: ["led"],
					summary: "Get LED",
					params: { path "channel": integer required "Channel" },
					responses: { 200 => ("State", "application/json", schema: LedState) },
				},
				POST "/led/{channel}" => TestApp::set_led {
					tags: ["led"],
					summary: "Set LED",
					params: { path "channel": integer required "Channel" },
					request_body: ("application/json", schema: LedState),
					responses: { 200 => ("Updated", "application/json") },
				},
			},
			fallback: TestApp::fallback,
		}
	}

	#[test]
	fn openapi_router_generates_merged_spec_and_has_zero_route_drift() {
		let spec = TestRouter::OPENAPI.spec_str();
		let doc = assert_valid_openapi_3_0_3(spec);
		assert!(spec.contains("\"/led/{channel}\":{\"get\":"));
		assert!(spec.contains(",\"post\":"));

		let mut router = TestRouter::new(TestApp { calls: 0 });
		let mut buf = [0u8; 64];

		let req_spec = parse_request(b"GET /openapi.json HTTP/1.1\r\nHost: d\r\n\r\n");
		if let Ok(req) = req_spec {
			let resp = poll_ready(router.handle(req, &mut buf));
			assert_eq!(resp.header, HEADER_OK_JSON);
			assert_eq!(resp.body, TestRouter::OPENAPI.spec_bytes());
		}

		// Every documented (method, path) must dispatch to a handler, never
		// fallback.
		let mut dispatched = 0usize;
		if let Some(paths) = doc.get("paths").and_then(super::JsonValue::as_object) {
			for (path, item) in paths {
				let Some(ops) = item.as_object() else {
					continue;
				};
				for (method, _) in ops {
					let concrete = path.replace("{channel}", "4");
					let mut raw = heapless::String::<128>::new();
					let _ = write!(
						&mut raw,
						"{} {concrete} HTTP/1.1\r\nHost: d\r\nContent-Length: 0\r\n\r\n",
						method.to_ascii_uppercase()
					);
					if let Ok(req) = parse_request(raw.as_bytes()) {
						let resp = poll_ready(router.handle(req, &mut buf));
						assert_ne!(
							resp.body, b"fallback",
							"route drift: documented `{method} {path}` hit fallback"
						);
						dispatched += 1;
					}
				}
			}
		}
		assert_eq!(dispatched, 3);
		assert_eq!(router.inner().calls, 3);

		let req_missing = parse_request(b"GET /unknown HTTP/1.1\r\nHost: d\r\n\r\n");
		if let Ok(req) = req_missing {
			let resp = poll_ready(router.handle(req, &mut buf));
			assert_eq!(resp.body, b"fallback");
		}
	}

	struct DummyStreaming;

	impl DummyStreaming {
		async fn ping<'a, 'sock>(
			&'a mut self,
			_req: ParsedRequest<'a>,
			_buf: &'a mut [u8],
			sender: crate::net::http::server::ResponseSender<'a, 'sock>,
		) where
			'sock: 'a,
		{
			let _ = sender.send(HEADER_OK_TEXT, b"pong").await;
		}
	}

	openapi_router! {
		streaming router TestStreamingRouter for DummyStreaming {
			title: "Streaming API",
			version: "1.0.0",
			routes: {
				GET "/ping" => DummyStreaming::ping {
					summary: "Ping",
					responses: { 200 => ("Pong", "text/plain") },
				},
			},
		}
	}

	#[test]
	fn streaming_openapi_router_exposes_valid_spec() {
		let spec = TestStreamingRouter::OPENAPI.spec_str();
		assert_valid_json(spec);
		assert!(spec.contains("\"/ping\":{\"get\":"));
		let router = TestStreamingRouter::new(DummyStreaming);
		let _ = router.into_inner();
	}
}
