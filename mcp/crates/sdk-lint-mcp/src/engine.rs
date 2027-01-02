//! Fast `syn`-based AST rule evaluator for dynamic SDK and project rules.

use crate::rules::{
	LintRule, RuleKind, Ruleset, ScopedOverride, Severity, TargetScope, collect_scoped_overrides,
};
use sdk_mcp_core::{CoreError, collect_files, rel_unix_path};
use std::{
	fs,
	path::{Path, PathBuf},
};
use syn::{
	Expr, ExprMacro, ExprMethodCall, ExprUnsafe, GenericArgument, ImplItemFn, Item, ItemFn,
	ItemImpl, ItemMod, ItemUse, PathArguments, StmtMacro, TraitItemFn, UseTree,
	spanned::Spanned,
	visit::{self, Visit},
};

/// A single finding emitted by the dynamic rule engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LintFinding {
	/// Rule identifier.
	pub rule_id: String,
	/// Severity level.
	pub severity: Severity,
	/// Relative file path with forward slashes.
	pub file: String,
	/// 1-based line number.
	pub line: usize,
	/// Concise diagnostic message.
	pub message: String,
}

/// Evaluates `ruleset` against all `.rs` files under `project_root` (or
/// `subpath`).
pub fn run_rules(
	project_root: &Path,
	is_sdk_repo: bool,
	ruleset: &Ruleset,
	only_rule_ids: Option<&[String]>,
	subpath: Option<&Path>,
) -> Result<Vec<LintFinding>, CoreError> {
	let active_rules: Vec<&LintRule> = ruleset
		.rules
		.iter()
		.filter(|r| match r.target_scope {
			TargetScope::All => true,
			TargetScope::Sdk => is_sdk_repo,
			TargetScope::Consumer => !is_sdk_repo,
		})
		.filter(|r| match only_rule_ids {
			Some(ids) => ids.iter().any(|id| id == &r.id),
			None => true,
		})
		.collect();

	if active_rules.is_empty() {
		return Ok(Vec::new());
	}

	let mut files: Vec<PathBuf> = Vec::new();
	if let Some(sub) = subpath {
		let scan_root = if sub.is_absolute() {
			sub.to_path_buf()
		} else {
			project_root.join(sub)
		};
		if scan_root.is_file() {
			files.push(scan_root);
		} else {
			collect_files(
				&scan_root,
				&|p| p.extension().and_then(|e| e.to_str()) == Some("rs"),
				&mut files,
			)?;
		}
	} else {
		collect_files(
			project_root,
			&|p| p.extension().and_then(|e| e.to_str()) == Some("rs"),
			&mut files,
		)?;
	}

	let scoped = collect_scoped_overrides(project_root)?;
	let mut findings = Vec::new();
	for path in files {
		let rel = rel_unix_path(project_root, &path);
		let file_rules = resolve_file_rules(&active_rules, &scoped, &rel, only_rule_ids);
		if file_rules.is_empty() {
			continue;
		}
		let source =
			fs::read_to_string(&path).map_err(|e| CoreError::io(path.display().to_string(), e))?;
		let refs: Vec<&LintRule> = file_rules.iter().map(|c| c.as_ref()).collect();
		evaluate_file(&rel, &source, &refs, &mut findings);
	}

	findings.sort_by(|a, b| {
		b.severity
			.cmp(&a.severity)
			.then_with(|| a.file.cmp(&b.file))
			.then_with(|| a.line.cmp(&b.line))
			.then_with(|| a.rule_id.cmp(&b.rule_id))
	});
	Ok(findings)
}

fn resolve_file_rules<'a>(
	base_rules: &[&'a LintRule],
	scoped: &'a [ScopedOverride],
	rel: &str,
	only_rule_ids: Option<&[String]>,
) -> Vec<std::borrow::Cow<'a, LintRule>> {
	let matching: Vec<&ScopedOverride> = scoped
		.iter()
		.filter(|s| rel.starts_with(&s.prefix))
		.collect();
	let mut out: Vec<std::borrow::Cow<'a, LintRule>> = base_rules
		.iter()
		.copied()
		.filter(|r| rule_applies_to_file(r, rel))
		.filter_map(|r| {
			let mut modified: Option<LintRule> = None;
			for ov_file in &matching {
				if let Some(ov) = ov_file.overrides.get(&r.id) {
					if ov.enabled == Some(false) {
						return None;
					}
					if let Some(sev) = ov.severity {
						let entry = modified.get_or_insert_with(|| LintRule {
							id: r.id.as_str().to_owned(),
							severity: r.severity,
							kind: r.kind,
							message: r.message.as_str().to_owned(),
							target_scope: r.target_scope,
							skip_tests: r.skip_tests,
							include_paths: r
								.include_paths
								.iter()
								.map(String::as_str)
								.map(str::to_owned)
								.collect(),
							exclude_paths: r
								.exclude_paths
								.iter()
								.map(String::as_str)
								.map(str::to_owned)
								.collect(),
							method: r.method.as_deref().map(str::to_owned),
							allow_receivers: r
								.allow_receivers
								.iter()
								.map(String::as_str)
								.map(str::to_owned)
								.collect(),
							paths: r
								.paths
								.iter()
								.map(String::as_str)
								.map(str::to_owned)
								.collect(),
							macros: r
								.macros
								.iter()
								.map(String::as_str)
								.map(str::to_owned)
								.collect(),
							arg_contains: r
								.arg_contains
								.iter()
								.map(String::as_str)
								.map(str::to_owned)
								.collect(),
							require_comment: r.require_comment.as_deref().map(str::to_owned),
							patterns: r
								.patterns
								.iter()
								.map(String::as_str)
								.map(str::to_owned)
								.collect(),
							allow_patterns: r
								.allow_patterns
								.iter()
								.map(String::as_str)
								.map(str::to_owned)
								.collect(),
							types: r
								.types
								.iter()
								.map(String::as_str)
								.map(str::to_owned)
								.collect(),
							forbid_arg_contains: r
								.forbid_arg_contains
								.iter()
								.map(String::as_str)
								.map(str::to_owned)
								.collect(),
						});
						entry.severity = sev;
					}
				}
			}
			Some(modified.map_or(std::borrow::Cow::Borrowed(r), std::borrow::Cow::Owned))
		})
		.collect();

	for ov_file in &matching {
		for extra in &ov_file.extra_rules {
			if let Some(ids) = only_rule_ids
				&& !ids.iter().any(|id| id == &extra.id)
			{
				continue;
			}
			if rule_applies_to_file(extra, rel) {
				out.push(std::borrow::Cow::Borrowed(extra));
			}
		}
	}
	out
}

fn rule_applies_to_file(rule: &LintRule, rel: &str) -> bool {
	if rule.skip_tests
		&& (rel.ends_with("/tests.rs") || rel == "tests.rs" || rel.starts_with("tests/"))
	{
		return false;
	}
	if !rule.include_paths.is_empty()
		&& !rule.include_paths.iter().any(|p| rel.contains(p.as_str()))
	{
		return false;
	}
	if rule.exclude_paths.iter().any(|p| rel.contains(p.as_str())) {
		return false;
	}
	true
}

fn evaluate_file(rel: &str, source: &str, rules: &[&LintRule], out: &mut Vec<LintFinding>) {
	let lines: Vec<&str> = source.lines().collect();

	// TextMatch rules run directly on non-comment lines.
	let text_rules: Vec<&LintRule> = rules
		.iter()
		.copied()
		.filter(|r| r.kind == RuleKind::TextMatch)
		.collect();
	if !text_rules.is_empty() {
		for (idx, line) in lines.iter().enumerate() {
			let trimmed = line.trim();
			if trimmed.starts_with("//") {
				continue;
			}
			let line_no = idx + 1;
			for rule in &text_rules {
				if is_inline_allowed(&lines, line_no, &rule.id) {
					continue;
				}
				if rule.patterns.iter().any(|p| line.contains(p.as_str()))
					&& !rule
						.allow_patterns
						.iter()
						.any(|p| line.to_ascii_lowercase().contains(&p.to_ascii_lowercase()))
				{
					out.push(LintFinding {
						rule_id: rule.id.as_str().to_owned(),
						severity: rule.severity,
						file: rel.to_string(),
						line: line_no,
						message: rule.message.as_str().to_owned(),
					});
				}
			}
		}
	}

	let ast_rules: Vec<&LintRule> = rules
		.iter()
		.copied()
		.filter(|r| r.kind != RuleKind::TextMatch)
		.collect();
	if ast_rules.is_empty() {
		return;
	}

	let Ok(syntax) = syn::parse_file(source) else {
		return;
	};

	let mut visitor = RuleVisitor {
		rel,
		lines: &lines,
		rules: &ast_rules,
		in_test_item: false,
		in_fn_depth: 0,
		out,
	};
	visitor.visit_file(&syntax);
}

struct RuleVisitor<'a> {
	rel: &'a str,
	lines: &'a [&'a str],
	rules: &'a [&'a LintRule],
	in_test_item: bool,
	in_fn_depth: usize,
	out: &'a mut Vec<LintFinding>,
}

impl<'a> RuleVisitor<'a> {
	fn emit(&mut self, rule: &LintRule, line: usize) {
		if rule.skip_tests && self.in_test_item {
			return;
		}
		if is_inline_allowed(self.lines, line, &rule.id) {
			return;
		}
		self.out.push(LintFinding {
			rule_id: rule.id.as_str().to_owned(),
			severity: rule.severity,
			file: self.rel.to_string(),
			line,
			message: rule.message.as_str().to_owned(),
		});
	}
}

impl<'ast> Visit<'ast> for RuleVisitor<'_> {
	fn visit_item_mod(&mut self, node: &'ast ItemMod) {
		let prev = self.in_test_item;
		if has_cfg_test(&node.attrs) {
			self.in_test_item = true;
		}
		visit::visit_item_mod(self, node);
		self.in_test_item = prev;
	}

	fn visit_item_fn(&mut self, node: &'ast ItemFn) {
		let prev = self.in_test_item;
		if has_test_attr(&node.attrs) || has_cfg_test(&node.attrs) {
			self.in_test_item = true;
		}
		if matches!(node.sig.safety, syn::Safety::Unsafe(_)) {
			let line = node.sig.span().start().line;
			for rule in self.rules {
				if rule.kind == RuleKind::UnsafeBlock {
					let marker = rule.require_comment.as_deref().unwrap_or("// SAFETY:");
					if !has_nearby_comment(self.lines, line, marker) {
						self.emit(rule, line);
					}
				}
			}
		}
		if !self.in_test_item && is_module_index_file(self.rel) {
			let line = node.sig.span().start().line;
			for rule in self.rules {
				if rule.kind == RuleKind::ModNoLogic {
					self.emit(rule, line);
				}
			}
		}
		self.in_fn_depth += 1;
		visit::visit_item_fn(self, node);
		self.in_fn_depth -= 1;
		self.in_test_item = prev;
	}

	fn visit_impl_item_fn(&mut self, node: &'ast ImplItemFn) {
		self.in_fn_depth += 1;
		visit::visit_impl_item_fn(self, node);
		self.in_fn_depth -= 1;
	}

	fn visit_trait_item_fn(&mut self, node: &'ast TraitItemFn) {
		self.in_fn_depth += 1;
		visit::visit_trait_item_fn(self, node);
		self.in_fn_depth -= 1;
	}

	fn visit_item_impl(&mut self, node: &'ast ItemImpl) {
		if !self.in_test_item && is_module_index_file(self.rel) {
			let line = node.impl_token.span().start().line;
			for rule in self.rules {
				if rule.kind == RuleKind::ModNoLogic {
					self.emit(rule, line);
				}
			}
		}
		visit::visit_item_impl(self, node);
	}

	fn visit_item_use(&mut self, node: &'ast ItemUse) {
		let mut paths = Vec::new();
		collect_use_paths(&node.tree, "", &mut paths);
		let line = node.span().start().line;
		for rule in self.rules {
			if rule.kind == RuleKind::UseInFn && self.in_fn_depth > 0 {
				self.emit(rule, line);
				continue;
			}
			if rule.kind != RuleKind::PathUse {
				continue;
			}
			let hit = paths.iter().any(|p| {
				rule.paths.iter().any(|bad| p.contains(bad.as_str()))
					&& !rule.allow_patterns.iter().any(|ok| p.contains(ok.as_str()))
			});
			if hit {
				self.emit(rule, line);
			}
		}
		visit::visit_item_use(self, node);
	}

	fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
		let path_str = path_to_string(&node.path);
		let line = node.span().start().line;
		for rule in self.rules {
			if rule.kind != RuleKind::PathUse {
				continue;
			}
			if rule.paths.iter().any(|bad| path_str.contains(bad.as_str()))
				&& !rule
					.allow_patterns
					.iter()
					.any(|ok| path_str.contains(ok.as_str()))
			{
				self.emit(rule, line);
			}
		}
		visit::visit_expr_path(self, node);
	}

	fn visit_expr_method_call(&mut self, node: &'ast ExprMethodCall) {
		let method_name = node.method.to_string();
		let line = node.method.span().start().line;
		for rule in self.rules {
			if rule.kind != RuleKind::MethodCall {
				continue;
			}
			if rule.method.as_deref() != Some(method_name.as_str()) {
				continue;
			}
			if !rule.allow_receivers.is_empty()
				&& receiver_allowed(&node.receiver, &rule.allow_receivers)
			{
				continue;
			}
			self.emit(rule, line);
		}
		visit::visit_expr_method_call(self, node);
	}

	fn visit_expr_macro(&mut self, node: &'ast ExprMacro) {
		check_macro(self, &node.mac);
		visit::visit_expr_macro(self, node);
	}

	fn visit_stmt_macro(&mut self, node: &'ast StmtMacro) {
		check_macro(self, &node.mac);
		visit::visit_stmt_macro(self, node);
	}

	fn visit_item(&mut self, node: &'ast Item) {
		if let Item::Macro(m) = node {
			check_macro(self, &m.mac);
		}
		visit::visit_item(self, node);
	}

	fn visit_path(&mut self, node: &'ast syn::Path) {
		let line = node.span().start().line;
		for seg in &node.segments {
			let ident = seg.ident.to_string();
			if let PathArguments::AngleBracketed(ref args) = seg.arguments {
				let args_text = quote_tokens_compact(args);
				for rule in self.rules {
					if rule.kind != RuleKind::GenericTypeArg {
						continue;
					}
					if rule.types.iter().any(|t| t == &ident)
						&& rule
							.forbid_arg_contains
							.iter()
							.any(|bad| args_text.contains(bad.as_str()))
					{
						self.emit(rule, line);
					}
				}
			}
		}
		visit::visit_path(self, node);
	}

	fn visit_expr_unsafe(&mut self, node: &'ast ExprUnsafe) {
		let line = node.unsafe_token.span().start().line;
		for rule in self.rules {
			if rule.kind == RuleKind::UnsafeBlock {
				let marker = rule.require_comment.as_deref().unwrap_or("// SAFETY:");
				if !has_nearby_comment(self.lines, line, marker) {
					self.emit(rule, line);
				}
			}
		}
		visit::visit_expr_unsafe(self, node);
	}
}

fn check_macro(visitor: &mut RuleVisitor<'_>, mac: &syn::Macro) {
	let name = mac
		.path
		.segments
		.last()
		.map(|s| s.ident.to_string())
		.unwrap_or_default();
	let line = mac.span().start().line;
	let tokens = mac.tokens.to_string().to_ascii_lowercase();

	for rule in visitor.rules {
		if rule.kind != RuleKind::MacroCall {
			continue;
		}
		if !rule.macros.iter().any(|m| m == &name) {
			continue;
		}
		if rule.arg_contains.is_empty()
			|| rule
				.arg_contains
				.iter()
				.any(|needle| tokens.contains(&needle.to_ascii_lowercase()))
		{
			visitor.emit(rule, line);
		}
	}
}

fn receiver_allowed(receiver: &Expr, allowed: &[String]) -> bool {
	let text = expr_hint(receiver).to_ascii_lowercase();
	allowed
		.iter()
		.any(|a| text.contains(&a.to_ascii_lowercase()))
}

fn expr_hint(expr: &Expr) -> String {
	match expr {
		Expr::Path(p) => path_to_string(&p.path),
		Expr::Field(f) => match &f.member {
			syn::Member::Named(id) => format!("{}.{}", expr_hint(&f.base), id),
			syn::Member::Unnamed(idx) => format!("{}.{}", expr_hint(&f.base), idx.index),
		},
		Expr::Reference(r) => expr_hint(&r.expr),
		Expr::Paren(p) => expr_hint(&p.expr),
		Expr::MethodCall(m) => {
			let base = expr_hint(&m.receiver);
			if base.is_empty() {
				m.method.to_string()
			} else {
				format!("{base}.{}", m.method)
			}
		}
		_ => String::new(),
	}
}

fn path_to_string(path: &syn::Path) -> String {
	path.segments
		.iter()
		.map(|s| s.ident.to_string())
		.collect::<Vec<_>>()
		.join("::")
}

fn collect_use_paths(tree: &UseTree, prefix: &str, out: &mut Vec<String>) {
	match tree {
		UseTree::Path(p) => {
			let next = if prefix.is_empty() {
				p.ident.to_string()
			} else {
				format!("{prefix}::{}", p.ident)
			};
			collect_use_paths(&p.tree, &next, out);
		}
		UseTree::Name(n) => {
			let full = if prefix.is_empty() {
				n.ident.to_string()
			} else {
				format!("{prefix}::{}", n.ident)
			};
			out.push(full);
		}
		UseTree::Rename(r) => {
			let full = if prefix.is_empty() {
				r.ident.to_string()
			} else {
				format!("{prefix}::{}", r.ident)
			};
			out.push(full);
		}
		UseTree::Glob(_) => out.push(format!("{prefix}::*")),
		UseTree::Group(g) => {
			for item in &g.items {
				collect_use_paths(item, prefix, out);
			}
		}
	}
}

fn is_module_index_file(rel: &str) -> bool {
	rel == "src/lib.rs"
		|| rel == "src/mod.rs"
		|| rel.ends_with("/mod.rs")
		|| rel.ends_with("/lib.rs")
}

fn quote_tokens_compact(args: &syn::AngleBracketedGenericArguments) -> String {
	let mut out = String::new();
	for arg in &args.args {
		match arg {
			GenericArgument::Type(ty) => push_type_hint(ty, &mut out),
			GenericArgument::AssocType(assoc) => push_type_hint(&assoc.ty, &mut out),
			_ => {}
		}
		out.push(' ');
	}
	out
}

fn push_type_hint(ty: &syn::Type, out: &mut String) {
	match ty {
		syn::Type::Path(p) => {
			for seg in &p.path.segments {
				out.push_str(&seg.ident.to_string());
				if let PathArguments::AngleBracketed(ref inner) = seg.arguments {
					out.push_str(&quote_tokens_compact(inner));
				}
			}
		}
		syn::Type::Reference(r) => push_type_hint(&r.elem, out),
		syn::Type::Slice(s) => push_type_hint(&s.elem, out),
		syn::Type::Array(a) => push_type_hint(&a.elem, out),
		syn::Type::Tuple(t) => {
			for elem in &t.elems {
				push_type_hint(elem, out);
			}
		}
		_ => {}
	}
}

fn has_cfg_test(attrs: &[syn::Attribute]) -> bool {
	attrs.iter().any(|a| {
		a.path().is_ident("cfg")
			&& a.meta
				.require_list()
				.is_ok_and(|list| list.tokens.to_string() == "test")
	})
}

fn has_test_attr(attrs: &[syn::Attribute]) -> bool {
	attrs.iter().any(|a| a.path().is_ident("test"))
}

fn has_nearby_comment(lines: &[&str], line_1based: usize, marker: &str) -> bool {
	let idx = line_1based.saturating_sub(1);
	if lines.get(idx).is_some_and(|l| l.contains(marker)) {
		return true;
	}
	// Walk upward through consecutive comment lines immediately above `unsafe`.
	let mut cursor = idx;
	let mut checked = 0usize;
	while cursor > 0 && checked < 6 {
		cursor -= 1;
		checked += 1;
		let trimmed = lines[cursor].trim();
		if trimmed.contains(marker) {
			return true;
		}
		if !trimmed.starts_with("//") {
			break;
		}
	}
	false
}

fn is_inline_allowed(lines: &[&str], line_1based: usize, rule_id: &str) -> bool {
	let needle = format!("lint:allow({rule_id})");
	let idx = line_1based.saturating_sub(1);
	if lines.get(idx).is_some_and(|l| l.contains(&needle)) {
		return true;
	}
	// Walk upward through up to 6 contiguous comment (`//`) or attribute
	// (`#[...]`) lines so formatter-wrapped suppression justifications keep
	// working.
	let mut cursor = idx;
	let mut checked = 0usize;
	while cursor > 0 && checked < 6 {
		cursor -= 1;
		checked += 1;
		let trimmed = lines[cursor].trim();
		if trimmed.contains(&needle) {
			return true;
		}
		if !(trimmed.starts_with("//") || trimmed.starts_with("#[")) {
			break;
		}
	}
	false
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::rules::{DEFAULT_RULES_TOML, parse_rules_toml};

	#[test]
	fn enforces_no_clone_except_arc_and_safety_comments() {
		let ruleset = parse_rules_toml(DEFAULT_RULES_TOML, "test".into()).unwrap();
		let src = r#"
use std::sync::Arc;

fn demo(s: &String, my_arc: Arc<u8>) {
	let _a = s.clone();
	let _b = Arc::clone(&my_arc);
	let _c = my_arc.clone();
	// SAFETY: test pointer
	let _d = unsafe { 1u8 };
	let _e = unsafe { 2u8 };
}
"#;
		let mut out = Vec::new();
		let refs: Vec<&LintRule> = ruleset.rules.iter().collect();
		evaluate_file("src/demo.rs", src, &refs, &mut out);

		assert!(out.iter().any(|f| f.rule_id == "no-clone" && f.line == 5));
		assert!(!out.iter().any(|f| f.rule_id == "no-clone" && f.line == 6));
		assert!(!out.iter().any(|f| f.rule_id == "no-clone" && f.line == 7));
		assert!(
			!out.iter()
				.any(|f| f.rule_id == "unsafe-needs-safety" && f.line == 9)
		);
		assert!(
			out.iter()
				.any(|f| f.rule_id == "unsafe-needs-safety" && f.line == 10)
		);
	}

	#[test]
	fn catches_stmt_macros_and_allows_spawner_spawn_expect() {
		let ruleset = parse_rules_toml(DEFAULT_RULES_TOML, "test".into()).unwrap();
		let src = r#"
fn boot(spawner: Spawner) {
	esp_println::println!("hi");
	spawner.spawn(task()).expect("task token");
	other().expect("must flag");
}
"#;
		let mut out = Vec::new();
		let refs: Vec<&LintRule> = ruleset.rules.iter().collect();
		evaluate_file("src/main.rs", src, &refs, &mut out);

		assert!(
			out.iter()
				.any(|f| f.rule_id == "no-raw-println" && f.line == 3)
		);
		assert!(!out.iter().any(|f| f.rule_id == "no-expect" && f.line == 4));
		assert!(out.iter().any(|f| f.rule_id == "no-expect" && f.line == 5));
	}

	#[test]
	fn forbids_use_inside_functions_but_allows_top_and_mod_tests() {
		let ruleset = parse_rules_toml(DEFAULT_RULES_TOML, "test".into()).unwrap();
		let src = r#"
use core::fmt;

fn foo() {
	use core::ops::Range;
	let _ = 1;
}

#[cfg(test)]
mod tests {
	use super::*;
}
"#;
		let mut out = Vec::new();
		let refs: Vec<&LintRule> = ruleset.rules.iter().collect();
		evaluate_file("src/demo.rs", src, &refs, &mut out);

		assert!(
			!out.iter()
				.any(|f| f.rule_id == "no-use-in-fn" && f.line == 2)
		);
		assert!(
			out.iter()
				.any(|f| f.rule_id == "no-use-in-fn" && f.line == 5)
		);
		assert!(
			!out.iter()
				.any(|f| f.rule_id == "no-use-in-fn" && f.line == 11)
		);
	}

	#[test]
	fn no_static_mut_ignores_static_lifetime_refs_and_flags_real_static_mut() {
		let ruleset = parse_rules_toml(DEFAULT_RULES_TOML, "test".into()).unwrap();
		let src = r#"
fn f(x: &'static mut u8) -> &'static mut u8 { x }
static mut BAD: u32 = 0;
// lint:allow(no-static-mut)
static mut OK: u32 = 0;
"#;
		let mut out = Vec::new();
		let refs: Vec<&LintRule> = ruleset.rules.iter().collect();
		evaluate_file("src/demo.rs", src, &refs, &mut out);

		assert!(
			!out.iter()
				.any(|f| f.rule_id == "no-static-mut" && f.line == 2)
		);
		assert!(
			out.iter()
				.any(|f| f.rule_id == "no-static-mut" && f.line == 3)
		);
		assert!(
			!out.iter()
				.any(|f| f.rule_id == "no-static-mut" && f.line == 5)
		);
	}

	#[test]
	fn inline_allow_survives_multiline_wrapped_comments_and_attributes() {
		let ruleset = parse_rules_toml(DEFAULT_RULES_TOML, "test".into()).unwrap();
		let src = r#"
#[cfg(feature = "psram-probe")]
// lint:allow(no-static-mut) -- rtc_fast persistent RAM requires static mut
// (wrapped continuation line produced by rustfmt)
static mut WRAPPED_OK: u32 = 0;

// lint:allow(no-static-mut) -- separated by blank line below

static mut NOT_ALLOWED: u32 = 0;
"#;
		let mut out = Vec::new();
		let refs: Vec<&LintRule> = ruleset.rules.iter().collect();
		evaluate_file("src/demo.rs", src, &refs, &mut out);

		assert!(
			!out.iter()
				.any(|f| f.rule_id == "no-static-mut" && f.line == 5)
		);
		assert!(
			out.iter()
				.any(|f| f.rule_id == "no-static-mut" && f.line == 9)
		);
	}
}
