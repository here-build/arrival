//! Deterministic pass clock capability (`arrival/clock`).
//!
//! Anchors all time queries to an explicit `started_at_ms` Unix epoch timestamp so
//! Scheme workflows stay 100% deterministic across crash recovery and Σ replay (analogous
//! to Temporal's `workflow.now()`). Zero external crates; `wasm32`-compatible.

use crate::helpers::{as_number, dict_key_name, require_dict, require_string};
use arrival_core::{ArrivalError, SchemeNumber, ValueId};
use arrival_eval::{NativeOutcome, RustCapability, StampedValue};
use std::sync::Arc;

/// Howard Hinnant's civil-from-days algorithm: days since 1970-01-01 → `(year, month, day)`.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    (y, m as u32, d as u32)
}

/// Howard Hinnant's days-from-civil algorithm: `(year, month, day)` → days since 1970-01-01.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = u64::from(m);
    let d = u64::from(d);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Format Unix epoch milliseconds as UTC ISO-8601 (`YYYY-MM-DDTHH:MM:SS.sssZ`).
pub fn format_iso_utc_ms(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let sub_ms = ms.rem_euclid(1000) as u32;
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400) as u32;
    let hour = sod / 3600;
    let min = (sod % 3600) / 60;
    let sec = sod % 60;
    let (year, month, day) = civil_from_days(days);
    if year < 0 {
        format!(
            "-{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            -year, month, day, hour, min, sec, sub_ms
        )
    } else {
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            year, month, day, hour, min, sec, sub_ms
        )
    }
}

/// Parse an ISO-8601 date (`YYYY-MM-DD`) or UTC/offset date-time
/// (`YYYY-MM-DDTHH:MM:SS[.sss][Z|+HH:MM|-HH:MM]`) into Unix epoch milliseconds.
pub fn parse_iso_to_ms(input: &str) -> Result<i64, ArrivalError> {
    let s = input.trim();
    if !s.is_ascii() {
        return Err(ArrivalError::door_with_code(
            "E-CLOCK-PARSE",
            format!("clock/parse-unix: non-ASCII characters in ISO-8601 date-time '{input}'"),
        ));
    }
    let bytes = s.as_bytes();
    if bytes.len() < 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(ArrivalError::door_with_code(
            "E-CLOCK-PARSE",
            format!("clock/parse-unix: invalid ISO-8601 date-time '{input}'"),
        ));
    }
    let year: i64 = s[0..4].parse().map_err(|_| {
        ArrivalError::door_with_code("E-CLOCK-PARSE", format!("invalid year in '{input}'"))
    })?;
    let month: u32 = s[5..7].parse().map_err(|_| {
        ArrivalError::door_with_code("E-CLOCK-PARSE", format!("invalid month in '{input}'"))
    })?;
    let day: u32 = s[8..10].parse().map_err(|_| {
        ArrivalError::door_with_code("E-CLOCK-PARSE", format!("invalid day in '{input}'"))
    })?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Err(ArrivalError::door_with_code(
            "E-CLOCK-PARSE",
            format!("out-of-range calendar date in '{input}'"),
        ));
    }
    let days = days_from_civil(year, month, day);
    if bytes.len() == 10 {
        return Ok(days * 86_400_000);
    }
    if bytes[10] != b'T' && bytes[10] != b't' && bytes[10] != b' ' {
        return Err(ArrivalError::door_with_code(
            "E-CLOCK-PARSE",
            format!("expected 'T' time separator in '{input}'"),
        ));
    }
    let rest = &s[11..];
    if rest.len() < 8 || rest.as_bytes()[2] != b':' || rest.as_bytes()[5] != b':' {
        return Err(ArrivalError::door_with_code(
            "E-CLOCK-PARSE",
            format!("invalid time portion in '{input}'"),
        ));
    }
    let hour: i64 = rest[0..2].parse().map_err(|_| {
        ArrivalError::door_with_code("E-CLOCK-PARSE", format!("invalid hour in '{input}'"))
    })?;
    let min: i64 = rest[3..5].parse().map_err(|_| {
        ArrivalError::door_with_code("E-CLOCK-PARSE", format!("invalid minute in '{input}'"))
    })?;
    let sec: i64 = rest[6..8].parse().map_err(|_| {
        ArrivalError::door_with_code("E-CLOCK-PARSE", format!("invalid second in '{input}'"))
    })?;
    if !(0..=23).contains(&hour) || !(0..=59).contains(&min) || !(0..=60).contains(&sec) {
        return Err(ArrivalError::door_with_code(
            "E-CLOCK-PARSE",
            format!("out-of-range clock time in '{input}'"),
        ));
    }

    let mut tail = &rest[8..];
    let mut sub_ms: i64 = 0;
    if let Some(after_dot) = tail.strip_prefix('.') {
        let digits_len = after_dot
            .bytes()
            .take_while(|b| b.is_ascii_digit())
            .count();
        let digits = &after_dot[..digits_len];
        if !digits.is_empty() {
            let padded = format!("{digits:0<3}");
            sub_ms = padded[..3].parse::<i64>().unwrap_or(0);
        }
        tail = &after_dot[digits_len..];
    }

    let tz_offset_ms: i64 = if tail.is_empty() || tail == "Z" || tail == "z" {
        0
    } else if (tail.starts_with('+') || tail.starts_with('-')) && tail.len() >= 6 {
        let sign = if tail.starts_with('+') { 1i64 } else { -1i64 };
        let tzh: i64 = tail[1..3].parse().map_err(|_| {
            ArrivalError::door_with_code("E-CLOCK-PARSE", format!("invalid tz hour in '{input}'"))
        })?;
        let tzm: i64 = tail[4..6].parse().map_err(|_| {
            ArrivalError::door_with_code("E-CLOCK-PARSE", format!("invalid tz minute in '{input}'"))
        })?;
        sign * (tzh * 3600 + tzm * 60) * 1000
    } else {
        return Err(ArrivalError::door_with_code(
            "E-CLOCK-PARSE",
            format!("unrecognized timezone suffix '{tail}' in '{input}'"),
        ));
    };

    let base_ms = (days * 86_400 + hour * 3600 + min * 60 + sec) * 1000 + sub_ms;
    Ok(base_ms - tz_offset_ms)
}

fn number_as_f64(arena: &arrival_core::ValueArena, id: ValueId, op: &str) -> Result<f64, ArrivalError> {
    let f = match as_number(arena, id, op)? {
        SchemeNumber::Exact(e) => e.num() as f64 / e.denom() as f64,
        SchemeNumber::Inexact(i) => i.0,
    };
    if !f.is_finite() {
        return Err(ArrivalError::type_error(
            "finite number",
            "non-finite",
            format!("{op}: expected finite number"),
        ));
    }
    Ok(f)
}

fn checked_add_delta_ms(started_at_ms: i64, delta_ms: f64, op: &str) -> Result<i64, ArrivalError> {
    if !delta_ms.is_finite() {
        return Err(ArrivalError::numeric_overflow(
            op,
            format!("{op}: non-finite time offset"),
        ));
    }
    let rounded = delta_ms.round();
    if rounded.abs() > i64::MAX as f64 {
        return Err(ArrivalError::numeric_overflow(
            op,
            format!("{op}: time offset {rounded} ms exceeds i64 range"),
        ));
    }
    let total = (started_at_ms as i128)
        .checked_add(rounded as i128)
        .and_then(|v| i64::try_from(v).ok())
        .ok_or_else(|| {
            ArrivalError::numeric_overflow(op, format!("{op}: resulting timestamp overflows i64"))
        })?;
    Ok(total)
}

fn dict_lookup(
    arena: &arrival_core::ValueArena,
    entries: &[(ValueId, ValueId)],
    key_name: &str,
) -> Option<ValueId> {
    entries
        .iter()
        .find(|&&(k, _)| dict_key_name(arena, k) == Some(key_name))
        .map(|&(_, v)| v)
}

/// Optional deterministic clock capability (`arrival/clock`) anchored at `started_at_ms`.
pub fn clock_capability(started_at_ms: i64) -> RustCapability {
    let mut b = RustCapability::define("arrival/clock");

    b = b.native_pure(
        "clock/now-ms",
        0,
        Some(0),
        Arc::new(move |ctx, _| {
            let res = ctx.alloc_exact_i64(started_at_ms)?;
            Ok(NativeOutcome::Value(StampedValue::unstamped(res)))
        }),
    );

    b = b.native_pure(
        "clock/now-unix",
        0,
        Some(0),
        Arc::new(move |ctx, _| {
            let res = ctx.alloc_exact_i64(started_at_ms.div_euclid(1000))?;
            Ok(NativeOutcome::Value(StampedValue::unstamped(res)))
        }),
    );

    b = b.native_pure(
        "clock/now-iso",
        0,
        Some(0),
        Arc::new(move |ctx, _| {
            let res = ctx.arena.alloc_string(format_iso_utc_ms(started_at_ms));
            Ok(NativeOutcome::Value(StampedValue::unstamped(res)))
        }),
    );

    b = b.native_pure(
        "clock/after-hours",
        1,
        Some(1),
        Arc::new(move |ctx, args| {
            let hours = number_as_f64(ctx.arena, args[0], "clock/after-hours")?;
            let target_ms = checked_add_delta_ms(
                started_at_ms,
                hours * 3_600_000.0,
                "clock/after-hours",
            )?;
            let res = ctx.alloc_exact_i64(target_ms.div_euclid(1000))?;
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "clock/iso-after-hours",
        1,
        Some(1),
        Arc::new(move |ctx, args| {
            let hours = number_as_f64(ctx.arena, args[0], "clock/iso-after-hours")?;
            let target_ms = checked_add_delta_ms(
                started_at_ms,
                hours * 3_600_000.0,
                "clock/iso-after-hours",
            )?;
            let res = ctx.arena.alloc_string(format_iso_utc_ms(target_ms));
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "clock/parse-unix",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let text = require_string(ctx.arena, args[0], "clock/parse-unix")?;
            let ms = parse_iso_to_ms(text)?;
            let res = ctx.alloc_exact_i64(ms.div_euclid(1000))?;
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    // `(clock/at {:at "ago"|"ahead"|"now" :days N :hours N :minutes N :seconds N :shape "iso"|"unix"|"ms"})`
    b = b.native_pure(
        "clock/at",
        1,
        Some(1),
        Arc::new(move |ctx, args| {
            let entries = require_dict(ctx.arena, args[0], "clock/at")?;
            let dir = match dict_lookup(ctx.arena, &entries, "at") {
                Some(v) => match ctx.arena.as_string(v) {
                    Some("ago") => -1.0,
                    Some("ahead") | Some("after") => 1.0,
                    Some("now") => 0.0,
                    _ => {
                        return Err(ArrivalError::door_with_code(
                            "E-CLOCK-SPEC",
                            "clock/at: :at must be \"ago\", \"ahead\", or \"now\"",
                        ));
                    }
                },
                None => 0.0,
            };

            let mut delta_ms = 0.0;
            for (field, factor_ms) in [
                ("days", 86_400_000.0),
                ("hours", 3_600_000.0),
                ("minutes", 60_000.0),
                ("seconds", 1_000.0),
            ] {
                if let Some(v) = dict_lookup(ctx.arena, &entries, field) {
                    delta_ms += number_as_f64(ctx.arena, v, "clock/at")? * factor_ms;
                }
            }
            let target_ms = checked_add_delta_ms(started_at_ms, dir * delta_ms, "clock/at")?;
            let shape = dict_lookup(ctx.arena, &entries, "shape")
                .and_then(|v| ctx.arena.as_string(v))
                .unwrap_or("iso");

            let res = match shape {
                "iso" => ctx.arena.alloc_string(format_iso_utc_ms(target_ms)),
                "unix" => ctx.alloc_exact_i64(target_ms.div_euclid(1000))?,
                "ms" => ctx.alloc_exact_i64(target_ms)?,
                other => {
                    return Err(ArrivalError::door_with_code(
                        "E-CLOCK-SPEC",
                        format!("clock/at: unsupported :shape '{other}' (expected \"iso\", \"unix\", or \"ms\")"),
                    ));
                }
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b.build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base_roster_nodes;
    use arrival_core::{ExtensionRegistry, ValueArena, expand_program, read_program};
    use arrival_eval::{CapabilityNode, Evaluator, StepOutcome, Vocabulary};

    fn eval_with_clock(started_at_ms: i64, src: &str) -> String {
        let mut arena = ValueArena::new();
        let mut roots = base_roster_nodes();
        roots.push(CapabilityNode::rust(clock_capability(started_at_ms)));
        let vocab = Vocabulary::assemble(&roots, &mut arena, Arc::new(ExtensionRegistry::new()))
            .expect("assemble");
        let (mut eval, scope) = Evaluator::from_vocabulary(&vocab, arena, true);
        let raw = read_program(src, eval.arena_mut()).expect("read");
        let exp = expand_program(&raw, eval.arena_mut()).expect("expand");
        eval.start_turn(&scope, &exp.forms);
        match eval.step_until_yield(None) {
            StepOutcome::Done(vals) => eval.arena().format_datum(vals[0]),
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn clock_formats_parses_and_computes_offsets_deterministically() {
        // 2026-12-23T12:00:00.000Z
        let ms = parse_iso_to_ms("2026-12-23T12:00:00.000Z").unwrap();
        assert_eq!(format_iso_utc_ms(ms), "2026-12-23T12:00:00.000Z");
        assert_eq!(eval_with_clock(ms, "(clock/now-iso)"), "\"2026-12-23T12:00:00.000Z\"");
        assert_eq!(
            eval_with_clock(ms, "(clock/iso-after-hours 2)"),
            "\"2026-12-23T14:00:00.000Z\""
        );
        assert_eq!(
            eval_with_clock(ms, r#"(clock/at {:at "ago" :days 1 :shape "iso"})"#),
            "\"2026-12-22T12:00:00.000Z\""
        );
        assert_eq!(
            eval_with_clock(ms, r#"(clock/parse-unix "2026-12-23T12:00:00Z")"#),
            (ms / 1000).to_string()
        );
    }

    #[test]
    fn polyglot_data_combinators_deep_merge_join_by_and_vector_chunk() {
        let ms = 0;
        assert_eq!(
            eval_with_clock(
                ms,
                "(deep-merge {:a 1 :nested {:x 10 :y 20}} {:nested {:y 99 :z 30} :b 2})"
            ),
            "{:a 1 :nested {:x 10 :y 99 :z 30} :b 2}"
        );
        assert_eq!(
            eval_with_clock(
                ms,
                r#"(join-by [{:id "1" :name "Alice"} {:id "2" :name "Bob"}] [{:id "2" :role "admin"}] :id)"#
            ),
            r#"#({:id "1" :name "Alice"} {:id "2" :name "Bob" :role "admin"})"#
        );
        assert_eq!(
            eval_with_clock(ms, "(vector-chunk [1 2 3 4 5] 2)"),
            "#(#(1 2) #(3 4) #(5))"
        );
    }

    #[test]
    fn wave0_vm02_vm05_stdlib_regressions() {
        // UTF-8 mid-codepoint safety in clock parser
        let err = parse_iso_to_ms("2026-12-23T12:00:€").unwrap_err();
        assert_eq!(err.code(), "E-CLOCK-PARSE");

        // Empty vector [] produces no phantom '() in SRFI-1 fold/remove
        assert_eq!(eval_with_clock(0, "(fold cons '() [])"), "()");
        assert_eq!(eval_with_clock(0, "(remove number? [])"), "()");

        // 3-arg assoc comparator order: (cmp obj (caar cur))
        assert_eq!(
            eval_with_clock(0, "(assoc 5 '((1 a) (10 b)) <)"),
            "(10 b)"
        );

        // deep-merge keyword/string key match + Nil skip
        assert_eq!(
            eval_with_clock(0, r#"(deep-merge {:a 1} {"a" 2} '())"#),
            r#"{"a" 2}"#
        );

        // join-by with keyword and empty-string keys
        assert_eq!(
            eval_with_clock(
                0,
                r#"(join-by [{:k :a :v 1} {:k "" :v 2}] [{:k :a :w 10} {:k "" :w 20}] :k)"#
            ),
            r#"#({:k :a :v 1 :w 10} {:k "" :v 2 :w 20})"#
        );

        // Complex doors on log(<0), asin(|x|>1), acos(|x|>1), expt(<0 non-int)
        for expr in [
            "(log -1)",
            "(asin 2)",
            "(acos -2)",
            "(expt -2 0.5)",
        ] {
            let mut arena = ValueArena::new();
            let roots = base_roster_nodes();
            let vocab = Vocabulary::assemble(&roots, &mut arena, Arc::new(ExtensionRegistry::new()))
                .expect("assemble");
            let (mut eval, scope) = Evaluator::from_vocabulary(&vocab, arena, false);
            let raw = read_program(expr, eval.arena_mut()).expect("read");
            let exp = expand_program(&raw, eval.arena_mut()).expect("expand");
            eval.start_turn(&scope, &exp.forms);
            match eval.step_until_yield(None) {
                StepOutcome::Err(e) => assert_eq!(e.code(), "E-COMPLEX-UNSUPPORTED", "{expr}"),
                other => panic!("expected E-COMPLEX-UNSUPPORTED for {expr}, got {other:?}"),
            }
        }
    }
}
