//! Machine-readable output: `--json`, `--template` and `--jq`.

use anyhow::{Context as _, anyhow};
use serde_json::Value;

use crate::format;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    Human,
    Json,
    /// minijinja template, rendered once per item when the document is an array.
    Template(String),
    /// jq filter applied to the whole document.
    Jq(String),
}

impl Output {
    pub fn from_flags(json: bool, template: Option<String>, jq: Option<String>) -> Self {
        match (template, jq) {
            (Some(t), _) => Self::Template(t),
            (_, Some(f)) => Self::Jq(f),
            _ if json => Self::Json,
            _ => Self::Human,
        }
    }

    pub fn is_human(&self) -> bool {
        matches!(self, Self::Human)
    }

    /// Prints `doc` in the selected machine-readable format.
    pub fn print(&self, doc: &impl serde::Serialize) -> anyhow::Result<()> {
        let doc = serde_json::to_value(doc)?;
        let text = match self {
            Self::Human | Self::Json => serde_json::to_string_pretty(&doc)? + "\n",
            Self::Template(t) => render_template(t, &doc)?,
            Self::Jq(f) => run_jq(f, doc)?,
        };
        print!("{text}");
        Ok(())
    }

    /// Prints one streamed item: a compact JSON line (NDJSON), or the template / jq result.
    pub fn print_line(&self, doc: &impl serde::Serialize) -> anyhow::Result<()> {
        use std::io::Write as _;
        let doc = serde_json::to_value(doc)?;
        let text = match self {
            Self::Human | Self::Json => serde_json::to_string(&doc)? + "\n",
            Self::Template(t) => render_template(t, &doc)?,
            Self::Jq(f) => run_jq_compact(f, doc, true)?,
        };
        let mut out = std::io::stdout().lock();
        out.write_all(text.as_bytes())?;
        out.flush()?;
        Ok(())
    }
}

/// Renders `template` once per element if `doc` is an array, otherwise once.
///
/// Object fields are top-level variables; the whole value is also available as `item`.
pub fn render_template(template: &str, doc: &Value) -> anyhow::Result<String> {
    let mut env = minijinja::Environment::new();
    env.add_filter("localtime", localtime);
    env.add_filter("ago", ago);
    let tmpl = env
        .template_from_str(template)
        .map_err(|e| anyhow!("invalid template: {e}"))?;

    let items: Vec<&Value> = match doc {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    let mut out = String::new();
    for item in items {
        let mut ctx = match item {
            Value::Object(map) => map.clone(),
            _ => serde_json::Map::new(),
        };
        ctx.entry("item").or_insert_with(|| item.clone());
        let line = tmpl
            .render(minijinja::Value::from(minijinja::value::Serde(&ctx)))
            .map_err(|e| anyhow!("template error: {e}"))?;
        out.push_str(&line);
        if !line.ends_with('\n') {
            out.push('\n');
        }
    }
    Ok(out)
}

/// `{{ timestamp | localtime }}` or `{{ timestamp | localtime("%H:%M") }}`.
fn localtime(value: String, fmt: Option<String>) -> Result<String, minijinja::Error> {
    let time = format::parse_time(&value).ok_or_else(|| {
        minijinja::Error::new(
            minijinja::ErrorKind::InvalidOperation,
            format!("not a timestamp: {value}"),
        )
    })?;
    Ok(time.format(fmt.as_deref().unwrap_or("%Y-%m-%d %H:%M")).to_string())
}

/// `{{ lastActivity | ago }}` → `5m`, `3h`, `2d`…
fn ago(value: String) -> Result<String, minijinja::Error> {
    let time = format::parse_time(&value).ok_or_else(|| {
        minijinja::Error::new(
            minijinja::ErrorKind::InvalidOperation,
            format!("not a timestamp: {value}"),
        )
    })?;
    Ok(format::ago(time, chrono::Local::now()))
}

/// Runs a jq filter like `jq`: one result per line, strings raw, other values pretty-printed.
pub fn run_jq(filter: &str, doc: Value) -> anyhow::Result<String> {
    run_jq_compact(filter, doc, false)
}

/// Like [`run_jq`]; with `compact`, values are printed on one line like `jq -c`.
pub fn run_jq_compact(filter: &str, doc: Value, compact: bool) -> anyhow::Result<String> {
    use jaq_core::load::{Arena, File, Loader};
    use jaq_core::{Compiler, Ctx, Vars, data, unwrap_valr};
    use jaq_json::Val;

    let defs = jaq_core::defs().chain(jaq_std::defs()).chain(jaq_json::defs());
    let funs = jaq_core::funs().chain(jaq_std::funs()).chain(jaq_json::funs());
    let loader = Loader::new(defs);
    let arena = Arena::default();
    let modules = loader
        .load(&arena, File { code: filter, path: () })
        .map_err(|errs| anyhow!("invalid jq filter: {}", load_errors(filter, errs)))?;
    let compiled = Compiler::default().with_funs(funs).compile(modules).map_err(|errs| {
        let names: Vec<String> = errs
            .into_iter()
            .flat_map(|(_, e)| e)
            .map(|(name, kind)| format!("unknown {} `{name}`", kind.as_str()))
            .collect();
        anyhow!("invalid jq filter: {}", names.join(", "))
    })?;

    let input = jaq_json::read::parse_single(serde_json::to_string(&doc)?.as_bytes())
        .map_err(|e| anyhow!("cannot convert input for jq: {e}"))?;
    let ctx = Ctx::<data::JustLut<Val>>::new(&compiled.lut, Vars::new([]));
    let mut out = String::new();
    for result in compiled.id.run((ctx, input)).map(unwrap_valr) {
        let val = result.map_err(|e| anyhow!("jq: {e}"))?;
        match val {
            Val::TStr(s) => out.push_str(&String::from_utf8_lossy(&s)),
            other => {
                let raw = other.to_string();
                match serde_json::from_str::<Value>(&raw) {
                    Ok(v) if compact => out.push_str(&serde_json::to_string(&v).context("jq output")?),
                    Ok(v) => out.push_str(&serde_json::to_string_pretty(&v).context("jq output")?),
                    Err(_) => out.push_str(&raw),
                }
            }
        }
        out.push('\n');
    }
    Ok(out)
}

fn load_errors(code: &str, errs: jaq_core::load::Errors<&str, ()>) -> String {
    use jaq_core::load::Error;

    let at = |rest: &str| {
        let offset = (rest.as_ptr() as usize).saturating_sub(code.as_ptr() as usize);
        let snippet: String = rest.chars().take(12).collect();
        if snippet.is_empty() {
            format!("end of input (column {})", offset + 1)
        } else {
            format!("`{snippet}` (column {})", offset + 1)
        }
    };
    let mut msgs = Vec::new();
    for (_, err) in errs {
        match err {
            Error::Io(e) => msgs.extend(e.into_iter().map(|(_, m)| m)),
            Error::Lex(e) => msgs.extend(
                e.into_iter()
                    .map(|(exp, rest)| format!("expected {} at {}", exp.as_str(), at(rest))),
            ),
            Error::Parse(e) => msgs.extend(
                e.into_iter()
                    .map(|(exp, rest)| format!("expected {} at {}", exp.as_str(), at(rest))),
            ),
        }
    }
    if msgs.is_empty() {
        "syntax error".to_owned()
    } else {
        msgs.join("; ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn flags_pick_one_mode() {
        assert_eq!(Output::from_flags(false, None, None), Output::Human);
        assert_eq!(Output::from_flags(true, None, None), Output::Json);
        assert_eq!(
            Output::from_flags(false, Some("{{id}}".into()), None),
            Output::Template("{{id}}".into())
        );
        assert_eq!(
            Output::from_flags(false, None, Some(".".into())),
            Output::Jq(".".into())
        );
    }

    #[test]
    fn template_renders_each_item() {
        let doc = json!([{"title": "A", "unreadCount": 2}, {"title": "B", "unreadCount": 0}]);
        let out = render_template("{{ title }}: {{ unreadCount }}", &doc).unwrap();
        assert_eq!(out, "A: 2\nB: 0\n");
    }

    #[test]
    fn template_exposes_item_and_localtime() {
        let doc = json!({"timestamp": "2026-05-05T20:20:12.497Z"});
        let out = render_template("{{ item.timestamp | localtime('%Y') }}", &doc).unwrap();
        assert_eq!(out, "2026\n");
        assert!(render_template("{{ title | localtime }}", &json!({"title": "x"})).is_err());
        assert!(render_template("{{ unclosed", &doc).is_err());
    }

    #[test]
    fn jq_prints_strings_raw_and_values_pretty() {
        let doc = json!([{"title": "A", "n": 1}, {"title": "B", "n": 2}]);
        assert_eq!(run_jq(".[].title", doc.clone()).unwrap(), "A\nB\n");
        assert_eq!(run_jq("map(.n) | add", doc.clone()).unwrap(), "3\n");
        assert_eq!(run_jq(".[0] | {n}", doc).unwrap(), "{\n  \"n\": 1\n}\n");
    }

    #[test]
    fn jq_errors_are_readable() {
        let err = run_jq(".[", json!([])).unwrap_err().to_string();
        assert!(err.starts_with("invalid jq filter: expected"), "{err}");
        let err = run_jq("nope", json!([])).unwrap_err().to_string();
        assert_eq!(err, "invalid jq filter: unknown filter `nope`");
        assert!(run_jq(".a.b", json!([1])).is_err());
    }
}
