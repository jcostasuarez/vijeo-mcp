//! Evidence attached to a captured value. A subsequent live quality test
//! cannot retroactively validate an earlier sample.
use super::super::conflicts::path;
use super::{trim, Analysis, Env, Range, Warning};
use std::collections::BTreeMap;

#[derive(Clone, Default)]
pub(super) struct Samples<'a>(BTreeMap<&'a str, Origin>);
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Origin {
    Unchecked(String),
    Failed(String),
    Nonfinite(&'static str),
}
impl<'a> Samples<'a> {
    pub(super) fn set(&mut self, name: &'a str, value: Option<Origin>) {
        if let Some(v) = value {
            self.0.insert(name, v);
        } else {
            self.0.remove(name);
        }
    }
    pub(super) fn join(&mut self, other: &Self) {
        // One representative origin per local, preferring explicit failures.
        for (&name, v) in &other.0 {
            if self.0.get(name).is_none_or(|old| old < v) {
                self.0.insert(name, v.clone());
            }
        }
    }
    pub(super) fn leave(&mut self, other: &Self, outer: impl Iterator<Item = &'a str>) {
        for name in outer {
            self.set(name, other.0.get(name).cloned());
        }
    }
    pub(super) fn refine(&mut self, t: &[&str], yes: bool) {
        let (t, yes) = if let ["!", rest @ ..] = t { (rest, !yes) } else { (t, yes) };
        let ["Float" | "Double", ".", test, "(", name, ")"] = t else { return };
        let Some(Origin::Nonfinite(kind)) = self.0.get(*name) else { return };
        if matches!((*test, yes), ("isFinite", true))
            || !yes && (*test == "isNaN" && *kind == "NaN" || *test == "isInfinite" && *kind != "NaN")
        {
            self.0.remove(*name);
        }
    }
}

fn constant(t: &[&str]) -> Option<&'static str> {
    match t {
        ["Double" | "Float", ".", "NaN"] => Some("NaN"),
        ["Double" | "Float", ".", "POSITIVE_INFINITY"] => Some("positive infinity"),
        ["Double" | "Float", ".", "NEGATIVE_INFINITY"] => Some("negative infinity"),
        _ => None,
    }
}

impl<'a> Analysis<'a, '_> {
    pub(super) fn origin(&self, r: Range<usize>, env: &Env) -> Option<Origin> {
        if self.record || r.len() > 512 {
            return None;
        }
        let t = trim(&self.t[r]);
        if t.iter()
            .any(|s| matches!(*s, "?" | "=" | "&&" | "||" | "==" | "!=" | "<" | ">" | "<=" | ">=" | "isNaN" | "isInfinite" | "isFinite"))
        {
            return None;
        }
        let mut result = None;
        for (i, &tok) in t.iter().enumerate() {
            if tok == "."
                && matches!(t.get(i + 1), Some(&("getIntValue" | "getFloatValue" | "getStringValue" | "X")))
                && t.get(i + 2) == Some(&"(")
            {
                let Some(tag) = path(&t[..i]) else { continue };
                if env.quality.good(&tag) || !(self.resolve)(tag.split('[').next()?).is_some_and(|x| x.external) {
                    continue;
                }
                let val = if env.quality.failed(&tag) { Origin::Failed(tag) } else { Origin::Unchecked(tag) };
                result = result.max(Some(val));
            } else if i == 0 || t[i - 1] != "." {
                if let Some(kind) = t.get(i..i + 3).and_then(constant) {
                    return Some(Origin::Nonfinite(kind));
                }
                if t.get(i + 1) != Some(&".") {
                    result = result.max(env.samples.0.get(tok).cloned());
                }
            }
        }
        result
    }

    pub(super) fn write_quality(&mut self, start: usize, dot: usize, end: usize, env: &Env) {
        if self.record || !matches!(self.t[dot + 1], "write" | "add" | "XW") {
            return;
        }
        let Some(dest) = path(&self.t[start..dot]) else { return };
        if (self.resolve)(dest.split('[').next().unwrap_or(&dest)).is_none() {
            return;
        }
        let args = self.split(dot + 3..end, ",");
        let n = usize::from(self.t[dot + 1] == "XW");
        let Some(arg) = args.get(n) else { return };
        let Some(origin) = self.origin(arg.clone(), env) else { return };
        let (code, msg) = match origin {
            Origin::Nonfinite(kind) => {
                (99191, format!("A value derived from {kind} may reach '{dest}'. Verify the invalid-value fallback."))
            }
            Origin::Failed(tag) => {
                (99188, format!("A sample read from '{tag}' on a failed quality check may reach '{dest}'. Verify fallback handling."))
            }
            Origin::Unchecked(tag) if env.quality.good(&tag) => {
                (99189, format!("'{dest}' uses a sample of '{tag}' captured before its quality check. Verify the sample at acquisition."))
            }
            Origin::Unchecked(tag) if tag != dest => {
                (99187, format!("A sample of '{tag}' acquired without a recognized quality check may reach '{dest}'. Verify the transfer."))
            }
            _ => return,
        };
        self.report(dot + 1, Warning, code, msg)
    }

    pub(super) fn decision_quality(&mut self, r: Range<usize>, env: &Env) {
        if self.record || r.len() > 512 {
            return;
        }
        let t = &self.t[r.clone()];
        if t.iter().any(|s| matches!(*s, "?" | "isNaN" | "isInfinite" | "isFinite" | "isDataQualityGood")) {
            return;
        }
        for (i, &name) in t.iter().enumerate() {
            if i > 0 && t[i - 1] == "." || t.get(i + 1) == Some(&".") {
                continue;
            }
            let Some(origin) = env.samples.0.get(name) else { continue };
            let reason = match origin {
                Origin::Unchecked(tag) => format!("an unchecked sample of '{tag}'"),
                Origin::Failed(tag) => format!("a sample of '{tag}' taken on failed quality"),
                Origin::Nonfinite(kind) => format!("a value derived from {kind}"),
            };
            self.report(
                r.start + i,
                Warning,
                99190,
                format!("Decision uses '{name}', which may contain {reason}. Verify the fallback path."),
            );
            break;
        }
    }

    pub(super) fn nan_comparison(&mut self, r: Range<usize>, env: &Env) {
        if self.record || r.len() > 512 {
            return;
        }
        for i in r.clone() {
            let op = self.t[i];
            if !matches!(op, "==" | "!=") {
                continue;
            }
            let is_nan = |t: &[&str]| {
                let t = trim(t);
                constant(t) == Some("NaN") || matches!(t,[x] if matches!(env.samples.0.get(x),Some(Origin::Nonfinite("NaN"))))
            };
            if is_nan(&self.t[r.start..i]) || is_nan(&self.t[i + 1..r.end]) {
                self.report(
                    i,
                    Warning,
                    99192,
                    format!("Comparison '{op}' with a possible NaN cannot test for NaN. Use a numeric NaN check."),
                );
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::validator::writes;
    fn codes(src: &str) -> Vec<u32> {
        let mut out = vec![];
        writes::script(
            src,
            false,
            &|name| {
                let mut tag = writes::scalar("REAL")?;
                tag.external = matches!(name, "Plant.Input" | "Level" | "Other" | "Array");
                Some(tag)
            },
            &mut |_, _, _, code, _| {
                if (99187..=99192).contains(&code) {
                    out.push(code)
                }
            },
        );
        out
    }
    #[test]
    fn sample_chain() {
        assert_eq!(codes("float x=Plant.Input.getFloatValue(); float y=x*2; Local.write(y);"), [99187]);
        assert_eq!(codes("if(!Level.isDataQualityGood()) Local.write(Level.getFloatValue());"), [99188]);
        assert_eq!(codes("float x=Level.getFloatValue(); if(Level.isDataQualityGood()) Local.write(x);"), [99189]);
        assert_eq!(codes("float x=Level.getFloatValue(); if(x>0) Local.write(1);"), [99190]);
        assert_eq!(codes("float x=0; x+=Level.getFloatValue(); Local.write(x);"), [99187]);
        assert_eq!(codes("if(Array[0].isDataQualityGood()) Local.write(Array[1].getFloatValue());"), [99187]);
    }
    #[test]
    fn reachable_paths() {
        assert_eq!(codes("float x=0; if(flag){x=Level.getFloatValue();} Local.write(x);"), [99187]);
        assert_eq!(codes("float x=0; while(flag){x=Level.getFloatValue();} Local.write(x);"), [99187]);
        for src in [
            "float x=0; if(Level.isDataQualityGood()){x=Level.getFloatValue();} Local.write(x);",
            "if(!Level.isDataQualityGood())return; Local.write(Level.getFloatValue());",
            "boolean ok=Level.isDataQualityGood(); if(ok) Local.write(Level.getFloatValue());",
            "float x=Level.getFloatValue(); {x=0;} Local.write(x);",
            "float x=0; if(flag){x=Level.getFloatValue();return;} Local.write(x);",
            "float x=0; if(false){x=Level.getFloatValue();} Local.write(x);",
            "if(Array[0].isDataQualityGood()) Local.write(Array[0].getFloatValue());",
            "Local.write(42); // Local.write(Level.getFloatValue());",
        ] {
            assert!(codes(src).is_empty(), "{src}")
        }
    }
    #[test]
    fn invalid_numbers() {
        assert_eq!(codes("Local.write(Float.NaN);"), [99191]);
        assert_eq!(codes("double x=Double.NEGATIVE_INFINITY; Local.write(x);"), [99191]);
        assert_eq!(codes("if(x!=Float.NaN) Local.write(x);"), [99192]);
        assert_eq!(codes("boolean b=Double.NaN==x;"), [99192]);
        assert!(codes("float x=Float.NaN; if(Float.isNaN(x))return; Local.write(x);").is_empty());
        assert!(codes("float x=Float.POSITIVE_INFINITY; if(Float.isInfinite(x))x=0; Local.write(x);").is_empty());
        assert!(codes("float x=Float.NaN; if(Double.isFinite(x)) Local.write(x);").is_empty());
        assert!(codes("Local.write(Float.isNaN(x));").is_empty());
    }
}
