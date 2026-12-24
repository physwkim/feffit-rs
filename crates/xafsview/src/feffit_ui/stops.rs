//! What of a `feffit.inp` stops a fit, found as the file is loaded.

use std::collections::HashSet;

use feffit::params::{ExprError, ParamError, Parameters};
use feffit::{
    FitDataSet, FitError, PATH_PNAMES, PathExpr, PathSpec, Spec, Transform, feffit_check,
};

use super::{FeffitInp, FeffitUi, FtSettings, in_name, of_line, on_transform_grid};

/// Every name `expr` reads, by itself and through the expressions of `params`;
/// those of functions too.
fn read_by(expr: &str, params: &Parameters) -> HashSet<String> {
    let names_in = |expr: &str| -> Vec<String> {
        let words = expr.split(|c| !in_name(c));
        words
            .map(|w| w.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.'))
            .map(str::to_owned)
            .collect()
    };
    let mut read = HashSet::new();
    let mut next = names_in(expr);
    while let Some(name) = next.pop() {
        if !read.contains(&name) {
            let expr = params.get(&name).and_then(|p| p.expr.as_deref());
            next.extend(expr.map(names_in).unwrap_or_default());
            read.insert(name);
        }
    }
    read
}

fn spec_mut<'a>(spec: &'a mut PathSpec, param: &str) -> Option<&'a mut Spec> {
    let PathSpec {
        degen,
        s02,
        e0,
        ei,
        deltar,
        sigma2,
        third,
        fourth,
    } = spec;
    let specs = [degen, s02, e0, ei, deltar, sigma2, third, fourth];
    let mut specs = PATH_PNAMES.into_iter().zip(specs);
    specs.find(|(name, _)| *name == param).map(|(_, spec)| spec)
}

/// The definition that `e` is about, and whether another value there or in what
/// it reads would do.
fn definition(e: &FitError, params: &Parameters) -> Option<(String, bool)> {
    let (name, by_value) = match e {
        FitError::Param(ParamError::Expr(name, why)) => {
            (name, matches!(why, ExprError::Argument(..)))
        }
        FitError::Param(ParamError::Number { name, .. } | ParamError::Bounds { name, .. }) => {
            (name, true)
        }
        FitError::Param(ParamError::Cycle(names)) => {
            let reads_itself = |name: &&String| {
                let expr = params.get(name).and_then(|p| p.expr.as_deref());
                expr.is_some_and(|expr| read_by(expr, params).contains(*name))
            };
            (names.iter().find(reads_itself)?, false)
        }
        FitError::Path {
            expr: Some(PathExpr::Definition(name)),
            ..
        } => (name, false),
        _ => return None,
    };
    Some((name.clone(), by_value))
}

impl FeffitUi {
    /// What of `inp`, which the tab holds with its paths, stops a fit: a
    /// sentence for each line, or for what no single line says. What
    /// [`feffit_check`] refuses is set aside until it refuses nothing more.
    pub fn stops_of(&self, inp: &FeffitInp) -> Vec<String> {
        let mut told = Vec::new();
        let mut tell = |line: Option<&str>, why: &str| {
            let why = why.trim_end_matches('.');
            told.push(match line {
                Some(line) => of_line(line, &format!("a fit stops at it: {why}")),
                None => format!("A fit stops: {why}."),
            });
        };

        let model = self.model_inputs(true);
        let rows = model.fitted();
        let (mut params, twice) = model.define();
        let given = params.clone();
        for (i, (name, why)) in twice.iter().enumerate() {
            let before = twice[..i].iter().filter(|(n, _)| n == name).count();
            tell(inp.definitions(name).nth(before + 1), why);
        }

        let mut own_ranges = true;
        let transform = self.ft.to_transform().or_else(|e| {
            tell(None, &e);
            own_ranges = false;
            FtSettings::default().to_transform()
        });
        let Ok(transform) = transform else {
            return told;
        };
        // The data are not of the file: any that fill the range will do, and no
        // longer ones, as a model may turn infinite past it.
        let data = |transform: Transform| {
            let (k, chi) = on_transform_grid(&transform, &[0.0, transform.kmax()], &[0.0; 2]);
            model.data_set(k, chi, transform)
        };
        let mut fit = [FitDataSet {
            dataset: data(transform),
            specs: model.specs(),
            epsilon_k: Some(1.0),
        }];

        // Expressions set aside: what they read is used by the fit.
        let mut aside: Vec<String> = Vec::new();
        // Whether a 1 stands for a value that is not known.
        let mut made_up = false;
        while let Err(e) = feffit_check(&params, &mut fit) {
            if let Some((name, by_value)) = definition(&e, &params) {
                if !(by_value && made_up) {
                    tell(inp.definitions(&name).next(), &model.refusal(e));
                }
                made_up = true;
                match params.get(&name).map(|p| (p.expr.clone(), p.vary)) {
                    Some((None, true)) => params.add_var(&name, 1.0),
                    Some((expr, _)) => {
                        aside.extend(expr);
                        params.add_fixed(&name, 1.0);
                    }
                    None => break,
                }
                continue;
            }
            match e {
                FitError::Path {
                    path,
                    expr: Some(PathExpr::Param(param)),
                    ..
                } => {
                    let line = inp.param_line(rows[path].number, param);
                    for (row, specs) in rows.iter().zip(&mut fit[0].specs) {
                        let of_it = inp.param_line(row.number, param) == line;
                        if let Some(spec) = spec_mut(specs, param).filter(|_| of_it)
                            && let Spec::Expr(expr) = std::mem::replace(spec, Spec::Const(1.0))
                        {
                            aside.push(expr);
                        }
                    }
                    made_up = true;
                    tell(line, &model.refusal(e));
                }
                FitError::Unused(names) => {
                    let with_every_path = !rows.is_empty() && rows.len() == inp.paths.len();
                    for name in names {
                        params.add_fixed(&name, params.value(&name).unwrap_or(1.0));
                        let used = |expr: &String| read_by(expr, &given).contains(&name);
                        if with_every_path && !aside.iter().any(used) {
                            let line = inp.definitions(&name).next();
                            tell(line, &FitError::Unused(vec![name.clone()]).to_string());
                        }
                    }
                }
                FitError::PathSymbolName(ref name) => {
                    tell(inp.definitions(name).next(), &e.to_string());
                    params.remove(name);
                }
                FitError::DataSet { .. } if own_ranges => {
                    tell(None, &model.refusal(e));
                    own_ranges = false;
                    let Ok(transform) = FtSettings::default().to_transform() else {
                        break;
                    };
                    fit[0].dataset = data(transform);
                }
                e => {
                    if !made_up {
                        tell(None, &model.refusal(e));
                    }
                    break;
                }
            }
        }
        told
    }
}
