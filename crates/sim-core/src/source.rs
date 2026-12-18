use crate::config::SourceCfg;
use crate::error::{Error, Result, ValidationError};
use crate::seed::Rng;
use crate::value::{DataType, Scalar, Value};

#[derive(Debug, Clone)]
pub enum CompiledSource {
    Constant(Value),
    Sine {
        amplitude: f64,
        period_s: f64,
        offset: f64,
        phase: f64,
        data_type: DataType,
    },
    Random {
        min: f64,
        max: f64,
        rng: Rng,
        data_type: DataType,
    },
    Ramp {
        step: f64,
        min: f64,
        max: f64,
        dir: f64,
        cur: f64,
        data_type: DataType,
    },
    Step {
        values: Vec<Value>,
        idx: usize,
        hold_s: f64,
        last_t: Option<f64>,
    },
    Expr {
        expr: String,
        node: evalexpr::Node,
        iter: u64,
        warned: bool,
        data_type: DataType,
    },
}

impl CompiledSource {
    pub fn compile(cfg: &SourceCfg, data_type: DataType, seed: u64, pointer: &str) -> Result<Self> {
        let count = [
            cfg.constant.is_some(),
            cfg.sine.is_some(),
            cfg.random.is_some(),
            cfg.ramp.is_some(),
            cfg.step.is_some(),
            cfg.expr.is_some(),
        ]
        .into_iter()
        .filter(|present| *present)
        .count();
        if count != 1 {
            return Err(ValidationError::new(
                pointer,
                "source must define exactly one of constant/sine/random/ramp/step/expr",
            )
            .into());
        }
        if let Some(source) = &cfg.constant {
            let value = source
                .value
                .clone()
                .into_value(data_type, &format!("{pointer}/constant"))?;
            return Ok(Self::Constant(value));
        }
        if let Some(source) = &cfg.sine {
            require_numeric(data_type, pointer, "sine")?;
            if !(source.period_s.is_finite() && source.period_s > 0.0) {
                return Err(ValidationError::new(
                    format!("{pointer}/sine/period_s"),
                    "period_s must be > 0",
                )
                .into());
            }
            return Ok(Self::Sine {
                amplitude: source.amplitude,
                period_s: source.period_s,
                offset: source.offset,
                phase: source.phase,
                data_type,
            });
        }
        if let Some(source) = &cfg.random {
            require_numeric(data_type, pointer, "random")?;
            if !(source.min.is_finite() && source.max.is_finite() && source.min <= source.max) {
                return Err(ValidationError::new(
                    format!("{pointer}/random"),
                    "min/max must be finite and min <= max",
                )
                .into());
            }
            return Ok(Self::Random {
                min: source.min,
                max: source.max,
                rng: Rng::new(source.seed.unwrap_or(seed)),
                data_type,
            });
        }
        if let Some(source) = &cfg.ramp {
            require_numeric(data_type, pointer, "ramp")?;
            if !(source.step.is_finite()
                && source.step != 0.0
                && source.min.is_finite()
                && source.max.is_finite()
                && source.min <= source.max)
            {
                return Err(ValidationError::new(
                    format!("{pointer}/ramp"),
                    "step must be non-zero and min <= max",
                )
                .into());
            }
            let cur = source.initial.unwrap_or(source.min);
            return Ok(Self::Ramp {
                step: source.step,
                min: source.min,
                max: source.max,
                dir: 1.0,
                cur,
                data_type,
            });
        }
        if let Some(source) = &cfg.step {
            if source.values.is_empty() {
                return Err(ValidationError::new(
                    format!("{pointer}/step/values"),
                    "values must not be empty",
                )
                .into());
            }
            let mut values = Vec::with_capacity(source.values.len());
            for (index, value) in source.values.iter().enumerate() {
                values.push(
                    value
                        .clone()
                        .into_value(data_type, &format!("{pointer}/step/values/{index}"))?,
                );
            }
            if !(source.hold_s.is_finite() && source.hold_s >= 0.0) {
                return Err(ValidationError::new(
                    format!("{pointer}/step/hold_s"),
                    "hold_s must be >= 0",
                )
                .into());
            }
            return Ok(Self::Step {
                values,
                idx: 0,
                hold_s: source.hold_s,
                last_t: None,
            });
        }
        if let Some(source) = &cfg.expr {
            require_numeric(data_type, pointer, "expr")?;
            let node = evalexpr::build_operator_tree(&source.expr).map_err(|error| {
                Error::Validation(ValidationError::new(
                    format!("{pointer}/expr/expr"),
                    format!("invalid expression: {error}"),
                ))
            })?;
            return Ok(Self::Expr {
                expr: source.expr.clone(),
                node,
                iter: 0,
                warned: false,
                data_type,
            });
        }
        unreachable!("source count checked")
    }

    pub fn tick(&mut self, t: f64) -> Option<Value> {
        match self {
            Self::Constant(value) => Some(value.clone()),
            Self::Sine {
                amplitude,
                period_s,
                offset,
                phase,
                data_type,
            } => {
                let value = *offset
                    + *amplitude * (2.0 * std::f64::consts::PI * t / *period_s + *phase).sin();
                Value::from_f64(value, *data_type, "source/sine").ok()
            }
            Self::Random {
                min,
                max,
                rng,
                data_type,
            } => Value::from_f64(rng.range(*min, *max), *data_type, "source/random").ok(),
            Self::Ramp {
                step,
                min,
                max,
                dir,
                cur,
                data_type,
            } => {
                let mut value = *cur + *dir * *step;
                if value >= *max {
                    value = *max;
                    *dir = -1.0;
                } else if value <= *min {
                    value = *min;
                    *dir = 1.0;
                }
                *cur = value;
                Value::from_f64(value, *data_type, "source/ramp").ok()
            }
            Self::Step {
                values,
                idx,
                hold_s,
                last_t,
            } => {
                if values.is_empty() {
                    return Some(Value::Null);
                }
                match *last_t {
                    None => *last_t = Some(t),
                    Some(last) if *hold_s <= 0.0 || t - last >= *hold_s => {
                        *idx = (*idx + 1) % values.len();
                        *last_t = Some(t);
                    }
                    Some(_) => {}
                }
                Some(values[*idx].clone())
            }
            Self::Expr {
                expr,
                node,
                iter,
                warned,
                data_type,
            } => {
                let context = ExprContext::new(t, *iter);
                match node.eval_number_with_context(&context) {
                    Ok(value) if value.is_finite() => {
                        *iter += 1;
                        Value::from_f64(value, *data_type, "source/expr").ok()
                    }
                    Ok(_) => {
                        if !*warned {
                            tracing_warn(expr, "non-finite expression result");
                            *warned = true;
                        }
                        None
                    }
                    Err(error) => {
                        if !*warned {
                            tracing_warn(expr, &format!("expression failed: {error}"));
                            *warned = true;
                        }
                        None
                    }
                }
            }
        }
    }
}

/// v1-compatible expression context: `t`, `iteration`, `pi`, `e` plus the
/// math functions v1's `ScriptContext` exposed. Keeping this in sim-core
/// (not Lua) is what makes the documented `source.expr: "sin(t) + 1"` shape
/// work for migrated point tables.
struct ExprContext {
    t: evalexpr::Value,
    iteration: evalexpr::Value,
}

impl ExprContext {
    fn new(t: f64, iteration: u64) -> Self {
        Self {
            t: evalexpr::Value::Float(t),
            iteration: evalexpr::Value::Float(iteration as f64),
        }
    }
}

const EXPR_PI: evalexpr::Value = evalexpr::Value::Float(std::f64::consts::PI);
const EXPR_E: evalexpr::Value = evalexpr::Value::Float(std::f64::consts::E);

impl evalexpr::Context for ExprContext {
    fn get_value(&self, identifier: &str) -> Option<&evalexpr::Value> {
        match identifier {
            "t" => Some(&self.t),
            "iteration" => Some(&self.iteration),
            "pi" => Some(&EXPR_PI),
            "e" => Some(&EXPR_E),
            _ => None,
        }
    }

    fn call_function(
        &self,
        identifier: &str,
        args: &evalexpr::Value,
    ) -> std::result::Result<evalexpr::Value, evalexpr::EvalexprError> {
        let unary = |f: fn(f64) -> f64| Ok(evalexpr::Value::Float(f(args.as_number()?)));
        let binary = |f: fn(f64, f64) -> f64| {
            let tuple = args.as_fixed_len_tuple(2)?;
            Ok(evalexpr::Value::Float(f(
                tuple[0].as_number()?,
                tuple[1].as_number()?,
            )))
        };
        match identifier {
            "sin" => unary(f64::sin),
            "cos" => unary(f64::cos),
            "tan" => unary(f64::tan),
            "sqrt" => unary(f64::sqrt),
            "abs" => unary(f64::abs),
            "ln" => unary(f64::ln),
            "exp" => unary(f64::exp),
            "floor" => unary(f64::floor),
            "ceil" => unary(f64::ceil),
            "min" => binary(f64::min),
            "max" => binary(f64::max),
            "pow" => binary(f64::powf),
            _ => Err(evalexpr::EvalexprError::FunctionIdentifierNotFound(
                identifier.to_string(),
            )),
        }
    }

    fn are_builtin_functions_disabled(&self) -> bool {
        false
    }

    fn set_builtin_functions_disabled(
        &mut self,
        _disabled: bool,
    ) -> std::result::Result<(), evalexpr::EvalexprError> {
        Err(evalexpr::EvalexprError::BuiltinFunctionsCannotBeDisabled)
    }
}

#[derive(Debug, Clone)]
pub struct SourceRuntime {
    pub source: CompiledSource,
    /// Device ticks between refreshes. `interval_ms` is rounded **up** to a
    /// whole number of ticks when the runtime is built, so the cadence is an
    /// exact count. Comparing wall time instead (the pre-D112 `t - last_t >=
    /// interval_s - 1e-9`) skipped every other tick under the real clock,
    /// because a real 1 s tick lands a few microseconds short of 1.0 s.
    pub interval_ticks: u64,
    /// Evaluations since the last refresh. Starts at `interval_ticks` so the
    /// first evaluation produces the source's initial value.
    ticks_since_refresh: u64,
}

impl SourceRuntime {
    pub fn new(source: CompiledSource, interval_ticks: u64) -> Self {
        let interval_ticks = interval_ticks.max(1);
        Self {
            source,
            interval_ticks,
            ticks_since_refresh: interval_ticks,
        }
    }

    pub fn due(&self) -> bool {
        self.ticks_since_refresh >= self.interval_ticks
    }

    pub fn tick(&mut self, t: f64) -> Option<Value> {
        if !self.due() {
            self.ticks_since_refresh += 1;
            return None;
        }
        // This evaluation counts as the first tick of the next interval.
        self.ticks_since_refresh = 1;
        self.source.tick(t)
    }
}

fn require_numeric(data_type: DataType, pointer: &str, source: &str) -> Result<()> {
    if !data_type.is_numeric() {
        return Err(ValidationError::new(
            pointer,
            format!("{source} source requires a numeric variable type"),
        )
        .into());
    }
    Ok(())
}

fn tracing_warn(expr: &str, message: &str) {
    eprintln!("warning: script source {expr:?}: {message}");
}

pub fn scalar_to_value(value: &Scalar, data_type: DataType, pointer: &str) -> Result<Value> {
    value.clone().into_value(data_type, pointer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::*;

    fn source(cfg: SourceCfg) -> SourceCfg {
        cfg
    }

    #[test]
    fn constant_source_is_typed() {
        let cfg = source(SourceCfg {
            constant: Some(ConstantSrc {
                value: Scalar::Int(3),
            }),
            ..Default::default()
        });
        let mut compiled = CompiledSource::compile(&cfg, DataType::U16, 1, "/source").unwrap();
        assert_eq!(compiled.tick(0.0), Some(Value::UInt(3)));
    }

    #[test]
    fn random_source_is_reproducible() {
        let cfg = source(SourceCfg {
            random: Some(RandomSrc {
                min: 0.0,
                max: 10.0,
                seed: None,
            }),
            ..Default::default()
        });
        let mut a = CompiledSource::compile(&cfg, DataType::F64, 42, "/source").unwrap();
        let mut b = CompiledSource::compile(&cfg, DataType::F64, 42, "/source").unwrap();
        for _ in 0..5 {
            assert_eq!(a.tick(1.0), b.tick(1.0));
        }
    }

    #[test]
    fn step_holds_value() {
        let cfg = source(SourceCfg {
            step: Some(StepSrc {
                values: vec![Scalar::Int(1), Scalar::Int(2)],
                hold_s: 1.0,
            }),
            ..Default::default()
        });
        let mut compiled = CompiledSource::compile(&cfg, DataType::U16, 1, "/source").unwrap();
        assert_eq!(compiled.tick(0.0), Some(Value::UInt(1)));
        assert_eq!(compiled.tick(0.5), Some(Value::UInt(1)));
        assert_eq!(compiled.tick(1.0), Some(Value::UInt(2)));
    }

    #[test]
    fn source_interval_defers_updates() {
        let cfg = source(SourceCfg {
            constant: Some(ConstantSrc {
                value: Scalar::Int(1),
            }),
            ..Default::default()
        });
        let compiled = CompiledSource::compile(&cfg, DataType::U16, 1, "/source").unwrap();
        // The gate counts evaluations, not wall time: the `t` values are only
        // what the source itself sees.
        let mut runtime = SourceRuntime::new(compiled, 2);
        assert_eq!(runtime.tick(0.0), Some(Value::UInt(1)));
        assert_eq!(runtime.tick(0.25), None);
        assert_eq!(runtime.tick(0.5), Some(Value::UInt(1)));
    }

    #[test]
    fn expr_uses_time_and_iteration() {
        let cfg = source(SourceCfg {
            expr: Some(ExprSrc {
                expr: "t + iteration".to_string(),
            }),
            ..Default::default()
        });
        let mut compiled = CompiledSource::compile(&cfg, DataType::F64, 1, "/source").unwrap();
        assert_eq!(compiled.tick(2.0), Some(Value::Float(2.0)));
        assert_eq!(compiled.tick(3.0), Some(Value::Float(4.0)));
    }

    #[test]
    fn expr_context_supports_v1_math_functions_and_constants() {
        let cfg = source(SourceCfg {
            expr: Some(ExprSrc {
                expr: "50 + 50 * sin(t / 15) + pi - pi + max(0, e - e)".to_string(),
            }),
            ..Default::default()
        });
        let mut compiled = CompiledSource::compile(&cfg, DataType::F64, 1, "/source").unwrap();
        assert_eq!(compiled.tick(0.0), Some(Value::Float(50.0)));
        let expected = 50.0 + 50.0 * (1.0f64 / 15.0).sin();
        match compiled.tick(1.0) {
            Some(Value::Float(value)) => assert!((value - expected).abs() < 1e-9),
            other => panic!("unexpected tick value {other:?}"),
        }
    }
}
