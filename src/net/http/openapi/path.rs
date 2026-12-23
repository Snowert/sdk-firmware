//! Allocation-free OpenAPI path-template matcher (e.g. `"/led/{channel}"`).

/// Matches `actual` against an OpenAPI `template` containing up to `N`
/// `{param}` path segments and returns the captured slices in order.
///
/// Each `{param}` matches exactly one non-empty path segment (delimited by
/// `/`). Returns `None` if segment counts differ, any literal segment does not
/// match, any `{param}` captures an empty segment, or the template contains a
/// different number of parameters than `N`.
pub fn match_path_params<'a, const N: usize>(
	actual: &'a str,
	template: &str,
) -> Option<[&'a str; N]> {
	if !actual.starts_with('/') || !template.starts_with('/') {
		return None;
	}
	let mut actual_segments = actual[1..].split('/');
	let mut template_segments = template[1..].split('/');
	let mut captures = [""; N];
	let mut capture_index = 0;

	loop {
		match (template_segments.next(), actual_segments.next()) {
			(Some(tpl), Some(act)) => {
				if is_param_segment(tpl) {
					if act.is_empty() || capture_index >= N {
						return None;
					}
					captures[capture_index] = act;
					capture_index += 1;
				} else if tpl != act {
					return None;
				}
			}
			(None, None) => {
				return if capture_index == N {
					Some(captures)
				} else {
					None
				};
			}
			_ => return None,
		}
	}
}

fn is_param_segment(segment: &str) -> bool {
	segment.len() >= 3 && segment.starts_with('{') && segment.ends_with('}')
}
