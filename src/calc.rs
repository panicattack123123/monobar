use crate::i18n::Lang;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalcResult {
    pub formatted: String,
    pub detail: String,
}

#[allow(dead_code)]
pub fn evaluate(input: &str) -> Option<CalcResult> {
    evaluate_with_lang(input, Lang::En)
}

pub fn evaluate_with_lang(input: &str, lang: Lang) -> Option<CalcResult> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.len() > 200 {
        return None;
    }

    // 1. Check base conversions: "<expr> to hex|bin|dec" / "в hex|bin|dec"
    if let Some(res) = try_base_conversion(trimmed) {
        return Some(res);
    }

    // 2. Check unit conversion: "<val> <unit> to|в|in <unit>"
    if let Some(res) = try_unit_conversion(trimmed) {
        return Some(res);
    }

    // 3. Check percentage queries: "15% of 2400", "15% от 2400", "2400 - 15%", "2400 + 20%"
    if let Some(res) = try_percentage(trimmed, lang) {
        return Some(res);
    }

    // 4. Hex/Bin literal standalone (e.g. "0xff" -> 255)
    let lower = trimmed.to_ascii_lowercase();
    if let Some(hex_body) = lower.strip_prefix("0x") {
        if !hex_body.is_empty() && hex_body.chars().all(|c| c.is_ascii_hexdigit()) {
            if let Ok(val) = u64::from_str_radix(hex_body, 16) {
                return Some(CalcResult {
                    formatted: val.to_string(),
                    detail: format!("0x{} -> dec · bin 0b{:b}", hex_body.to_uppercase(), val),
                });
            }
        }
    }
    if let Some(bin_body) = lower.strip_prefix("0b") {
        if !bin_body.is_empty() && bin_body.chars().all(|c| c == '0' || c == '1') {
            if let Ok(val) = u64::from_str_radix(bin_body, 2) {
                return Some(CalcResult {
                    formatted: val.to_string(),
                    detail: format!("0b{} -> dec · hex 0x{:X}", bin_body, val),
                });
            }
        }
    }

    // 5. General arithmetic expression (must contain an operator or function call so plain numbers don't trigger)
    let expr = normalize_expression(trimmed);
    if !has_math_intent(&expr) {
        return None;
    }

    let val = eval_expr(&expr)?;
    if !val.is_finite() {
        return None;
    }

    let formatted = format_number(val);
    Some(CalcResult {
        formatted: formatted.clone(),
        detail: format!("{} = {}", trimmed, formatted),
    })
}

fn try_base_conversion(input: &str) -> Option<CalcResult> {
    let lower = input.to_lowercase();
    let (lhs, target) = split_conversion_arrow(&lower)?;
    let target = target.trim();

    let n = if let Some(h) = lhs.trim().strip_prefix("0x") {
        i128::from_str_radix(h, 16).ok()?
    } else if let Some(b) = lhs.trim().strip_prefix("0b") {
        i128::from_str_radix(b, 2).ok()?
    } else {
        let norm = normalize_expression(lhs.trim());
        let val = eval_expr(&norm)?;
        if !val.is_finite() || val.fract().abs() > 1e-9 || val.abs() > 9e15 {
            return None;
        }
        val.round() as i128
    };

    match target {
        "hex" | "16" => {
            let formatted = if n < 0 {
                format!("-0x{:X}", -n)
            } else {
                format!("0x{:X}", n)
            };
            Some(CalcResult {
                formatted: formatted.clone(),
                detail: format!("{} -> {}", n, formatted),
            })
        }
        "bin" | "2" => {
            let formatted = if n < 0 {
                format!("-0b{:b}", -n)
            } else {
                format!("0b{:b}", n)
            };
            Some(CalcResult {
                formatted: formatted.clone(),
                detail: format!("{} -> {}", n, formatted),
            })
        }
        "dec" | "10" => {
            let formatted = n.to_string();
            Some(CalcResult {
                formatted: formatted.clone(),
                detail: format!("{} -> dec", lhs.trim()),
            })
        }
        _ => None,
    }
}

fn try_percentage(input: &str, lang: Lang) -> Option<CalcResult> {
    let lower = input.to_lowercase().replace(',', ".");

    // "15% of 2400" / "15% от 2400"
    for kw in ["% of ", "% от "] {
        if let Some(pos) = lower.find(kw) {
            let p_str = lower[..pos].trim();
            let base_str = lower[pos + kw.len()..].trim();
            let p = eval_expr(&normalize_expression(p_str))?;
            let base = eval_expr(&normalize_expression(base_str))?;
            let res = base * (p / 100.0);
            if !res.is_finite() {
                return None;
            }
            let formatted = format_number(res);
            let detail = if lang == Lang::Ru {
                format!("{}% от {} = {}", format_number(p), format_number(base), formatted)
            } else {
                format!("{}% of {} = {}", format_number(p), format_number(base), formatted)
            };
            return Some(CalcResult {
                formatted: formatted.clone(),
                detail,
            });
        }
    }

    // "2400 - 15%" / "2400 + 20%"
    if lower.ends_with('%') {
        let without_pct = lower[..lower.len() - 1].trim();
        // Find last '+' or '-' that separates base and percentage
        if let Some(op_idx) = without_pct.rfind(['+', '-']) {
            if op_idx > 0 {
                let op = without_pct.as_bytes()[op_idx] as char;
                let base_str = without_pct[..op_idx].trim();
                let pct_str = without_pct[op_idx + 1..].trim();
                let base = eval_expr(&normalize_expression(base_str))?;
                let pct = eval_expr(&normalize_expression(pct_str))?;
                let delta = base * (pct / 100.0);
                let res = if op == '+' { base + delta } else { base - delta };
                if !res.is_finite() {
                    return None;
                }
                let formatted = format_number(res);
                return Some(CalcResult {
                    formatted: formatted.clone(),
                    detail: format!(
                        "{} {} {}% ({}) = {}",
                        format_number(base),
                        op,
                        format_number(pct),
                        format_number(delta),
                        formatted
                    ),
                });
            }
        }
    }

    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnitKind {
    Length(LengthUnit),
    Weight(WeightUnit),
    Temp(TempUnit),
    Data(DataUnit),
    Time(TimeUnit),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LengthUnit {
    Mm,
    Cm,
    M,
    Km,
    In,
    Ft,
    Yd,
    Mi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WeightUnit {
    G,
    Kg,
    Oz,
    Lb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TempUnit {
    C,
    F,
    K,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DataUnit {
    B,
    Kb,
    Mb,
    Gb,
    Tb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimeUnit {
    Ms,
    Sec,
    Min,
    Hour,
    Day,
}

fn parse_unit(u: &str) -> Option<(UnitKind, &'static str)> {
    match u.trim().to_lowercase().as_str() {
        "mm" | "мм" => Some((UnitKind::Length(LengthUnit::Mm), "mm")),
        "cm" | "см" => Some((UnitKind::Length(LengthUnit::Cm), "cm")),
        "m" | "м" => Some((UnitKind::Length(LengthUnit::M), "m")),
        "km" | "км" => Some((UnitKind::Length(LengthUnit::Km), "km")),
        "in" | "inch" | "inches" | "дюйм" | "дюймов" => Some((UnitKind::Length(LengthUnit::In), "in")),
        "ft" | "foot" | "feet" => Some((UnitKind::Length(LengthUnit::Ft), "ft")),
        "yd" | "yard" | "yards" => Some((UnitKind::Length(LengthUnit::Yd), "yd")),
        "mi" | "mile" | "miles" | "миль" => Some((UnitKind::Length(LengthUnit::Mi), "mi")),

        "g" | "г" | "гр" => Some((UnitKind::Weight(WeightUnit::G), "g")),
        "kg" | "кг" => Some((UnitKind::Weight(WeightUnit::Kg), "kg")),
        "oz" | "унций" => Some((UnitKind::Weight(WeightUnit::Oz), "oz")),
        "lb" | "lbs" | "фунт" | "фунтов" => Some((UnitKind::Weight(WeightUnit::Lb), "lb")),

        "c" | "°c" | "celsius" | "ц" => Some((UnitKind::Temp(TempUnit::C), "°C")),
        "f" | "°f" | "fahrenheit" | "ф" => Some((UnitKind::Temp(TempUnit::F), "°F")),
        "k" | "kelvin" | "к" => Some((UnitKind::Temp(TempUnit::K), "K")),

        "b" | "byte" | "bytes" | "б" => Some((UnitKind::Data(DataUnit::B), "B")),
        "kb" | "кб" => Some((UnitKind::Data(DataUnit::Kb), "KB")),
        "mb" | "мб" => Some((UnitKind::Data(DataUnit::Mb), "MB")),
        "gb" | "гб" => Some((UnitKind::Data(DataUnit::Gb), "GB")),
        "tb" | "тб" => Some((UnitKind::Data(DataUnit::Tb), "TB")),

        "ms" | "мс" => Some((UnitKind::Time(TimeUnit::Ms), "ms")),
        "s" | "sec" | "secs" | "с" | "сек" => Some((UnitKind::Time(TimeUnit::Sec), "s")),
        "min" | "mins" | "мин" => Some((UnitKind::Time(TimeUnit::Min), "min")),
        "h" | "hr" | "hrs" | "ч" | "час" => Some((UnitKind::Time(TimeUnit::Hour), "h")),
        "d" | "day" | "days" | "д" | "дн" => Some((UnitKind::Time(TimeUnit::Day), "d")),

        _ => None,
    }
}

fn split_conversion_arrow(lower: &str) -> Option<(&str, &str)> {
    for sep in [" to ", " in ", " into ", " в ", " -> "] {
        if let Some(pos) = lower.rfind(sep) {
            return Some((&lower[..pos], &lower[pos + sep.len()..]));
        }
    }
    None
}

fn try_unit_conversion(input: &str) -> Option<CalcResult> {
    let lower = input.to_lowercase();
    let (lhs, rhs) = split_conversion_arrow(&lower)?;
    let (to_unit, to_label) = parse_unit(rhs)?;

    let lhs_trim = lhs.trim();
    // Split trailing unit letters from numeric prefix (handles both "100km" and "100 km")
    let split_idx = lhs_trim
        .char_indices()
        .rfind(|(_, ch)| ch.is_ascii_digit() || *ch == '.' || *ch == ',' || *ch == ')')
        .map(|(i, c)| i + c.len_utf8())?;

    let num_part = lhs_trim[..split_idx].trim();
    let unit_part = lhs_trim[split_idx..].trim();
    if unit_part.is_empty() || num_part.is_empty() {
        return None;
    }

    let (from_unit, from_label) = parse_unit(unit_part)?;
    let val = eval_expr(&normalize_expression(num_part))?;
    if !val.is_finite() {
        return None;
    }

    let converted = convert_units(val, from_unit, to_unit)?;
    let formatted_num = format_number(converted);
    let formatted = format!("{} {}", formatted_num, to_label);

    Some(CalcResult {
        formatted: formatted.clone(),
        detail: format!("{} {} = {}", format_number(val), from_label, formatted),
    })
}

fn convert_units(val: f64, from: UnitKind, to: UnitKind) -> Option<f64> {
    match (from, to) {
        (UnitKind::Length(a), UnitKind::Length(b)) => {
            let meters = val
                * match a {
                    LengthUnit::Mm => 0.001,
                    LengthUnit::Cm => 0.01,
                    LengthUnit::M => 1.0,
                    LengthUnit::Km => 1000.0,
                    LengthUnit::In => 0.0254,
                    LengthUnit::Ft => 0.3048,
                    LengthUnit::Yd => 0.9144,
                    LengthUnit::Mi => 1609.344,
                };
            Some(
                meters
                    / match b {
                        LengthUnit::Mm => 0.001,
                        LengthUnit::Cm => 0.01,
                        LengthUnit::M => 1.0,
                        LengthUnit::Km => 1000.0,
                        LengthUnit::In => 0.0254,
                        LengthUnit::Ft => 0.3048,
                        LengthUnit::Yd => 0.9144,
                        LengthUnit::Mi => 1609.344,
                    },
            )
        }
        (UnitKind::Weight(a), UnitKind::Weight(b)) => {
            let grams = val
                * match a {
                    WeightUnit::G => 1.0,
                    WeightUnit::Kg => 1000.0,
                    WeightUnit::Oz => 28.349523125,
                    WeightUnit::Lb => 453.59237,
                };
            Some(
                grams
                    / match b {
                        WeightUnit::G => 1.0,
                        WeightUnit::Kg => 1000.0,
                        WeightUnit::Oz => 28.349523125,
                        WeightUnit::Lb => 453.59237,
                    },
            )
        }
        (UnitKind::Temp(a), UnitKind::Temp(b)) => {
            let celsius = match a {
                TempUnit::C => val,
                TempUnit::F => (val - 32.0) * 5.0 / 9.0,
                TempUnit::K => val - 273.15,
            };
            Some(match b {
                TempUnit::C => celsius,
                TempUnit::F => celsius * 9.0 / 5.0 + 32.0,
                TempUnit::K => celsius + 273.15,
            })
        }
        (UnitKind::Data(a), UnitKind::Data(b)) => {
            let bytes = val
                * match a {
                    DataUnit::B => 1.0,
                    DataUnit::Kb => 1024.0,
                    DataUnit::Mb => 1024.0 * 1024.0,
                    DataUnit::Gb => 1024.0 * 1024.0 * 1024.0,
                    DataUnit::Tb => 1024.0 * 1024.0 * 1024.0 * 1024.0,
                };
            Some(
                bytes
                    / match b {
                        DataUnit::B => 1.0,
                        DataUnit::Kb => 1024.0,
                        DataUnit::Mb => 1024.0 * 1024.0,
                        DataUnit::Gb => 1024.0 * 1024.0 * 1024.0,
                        DataUnit::Tb => 1024.0 * 1024.0 * 1024.0 * 1024.0,
                    },
            )
        }
        (UnitKind::Time(a), UnitKind::Time(b)) => {
            let secs = val
                * match a {
                    TimeUnit::Ms => 0.001,
                    TimeUnit::Sec => 1.0,
                    TimeUnit::Min => 60.0,
                    TimeUnit::Hour => 3600.0,
                    TimeUnit::Day => 86400.0,
                };
            Some(
                secs / match b {
                    TimeUnit::Ms => 0.001,
                    TimeUnit::Sec => 1.0,
                    TimeUnit::Min => 60.0,
                    TimeUnit::Hour => 3600.0,
                    TimeUnit::Day => 86400.0,
                },
            )
        }
        _ => None,
    }
}

fn normalize_expression(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    for i in 0..chars.len() {
        let c = chars[i];
        match c {
            ',' => out.push('.'),
            '×' | 'х' | 'Х' => out.push('*'),
            '÷' => out.push('/'),
            '−' => out.push('-'),
            ' ' | '\u{00A0}' | '_' => {
                // Keep spaces out (acts as thousands separator cleanly)
            }
            'x' | 'X' => {
                let prev_digit = i > 0 && (chars[i - 1].is_ascii_digit() || chars[i - 1] == ')');
                let next_digit = i + 1 < chars.len()
                    && (chars[i + 1].is_ascii_digit()
                        || chars[i + 1] == '('
                        || (chars[i + 1] == ' ' && i + 2 < chars.len() && chars[i + 2].is_ascii_digit()));
                if prev_digit && next_digit {
                    out.push('*');
                } else {
                    out.push(c);
                }
            }
            _ => out.push(c),
        }
    }
    out
}

fn has_math_intent(expr: &str) -> bool {
    if expr.is_empty() {
        return false;
    }
    let has_op = expr.contains('+')
        || expr.contains('-')
        || expr.contains('*')
        || expr.contains('/')
        || expr.contains('%')
        || expr.contains('^');
    let has_fn = ["sqrt(", "abs(", "round(", "floor(", "ceil(", "sin(", "cos(", "tan(", "ln(", "log("]
        .iter()
        .any(|f| expr.to_ascii_lowercase().contains(f));
    has_op || has_fn
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Num(f64),
    Ident(String),
    Plus,
    Minus,
    Mul,
    Div,
    Mod,
    Pow,
    LParen,
    RParen,
}

fn tokenize(expr: &str) -> Option<Vec<Token>> {
    let bytes = expr.as_bytes();
    let mut i = 0;
    let mut tokens = Vec::new();

    while i < bytes.len() {
        let ch = bytes[i] as char;
        if ch.is_ascii_digit() || ch == '.' {
            let start = i;
            let mut dots = 0;
            while i < bytes.len() {
                let c = bytes[i] as char;
                if c.is_ascii_digit() {
                    i += 1;
                } else if c == '.' {
                    dots += 1;
                    if dots > 1 {
                        return None;
                    }
                    i += 1;
                } else {
                    break;
                }
            }
            let num: f64 = expr[start..i].parse().ok()?;
            tokens.push(Token::Num(num));
        } else if ch.is_ascii_alphabetic() {
            let start = i;
            while i < bytes.len() && (bytes[i] as char).is_ascii_alphanumeric() {
                i += 1;
            }
            let ident = expr[start..i].to_ascii_lowercase();
            tokens.push(Token::Ident(ident));
        } else {
            let tok = match ch {
                '+' => Token::Plus,
                '-' => Token::Minus,
                '*' => Token::Mul,
                '/' => Token::Div,
                '%' => Token::Mod,
                '^' => Token::Pow,
                '(' => Token::LParen,
                ')' => Token::RParen,
                _ => return None,
            };
            tokens.push(tok);
            i += 1;
        }
    }

    Some(tokens)
}

const MAX_PARSE_DEPTH: usize = 64;

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn enter(&mut self) -> Option<()> {
        if self.depth >= MAX_PARSE_DEPTH {
            return None;
        }
        self.depth += 1;
        Some(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        if self.pos < self.tokens.len() {
            let t = self.tokens[self.pos].clone();
            self.pos += 1;
            Some(t)
        } else {
            None
        }
    }

    fn parse_expr(&mut self) -> Option<f64> {
        let mut left = self.parse_term()?;
        while let Some(tok) = self.peek() {
            match tok {
                Token::Plus => {
                    self.next();
                    left += self.parse_term()?;
                }
                Token::Minus => {
                    self.next();
                    left -= self.parse_term()?;
                }
                _ => break,
            }
        }
        Some(left)
    }

    fn parse_term(&mut self) -> Option<f64> {
        let mut left = self.parse_unary()?;
        while let Some(tok) = self.peek() {
            match tok {
                Token::Mul => {
                    self.next();
                    left *= self.parse_unary()?;
                }
                Token::Div => {
                    self.next();
                    let rhs = self.parse_unary()?;
                    if rhs == 0.0 {
                        return None;
                    }
                    left /= rhs;
                }
                Token::Mod => {
                    self.next();
                    let rhs = self.parse_unary()?;
                    if rhs == 0.0 {
                        return None;
                    }
                    left %= rhs;
                }
                _ => break,
            }
        }
        Some(left)
    }

    fn parse_power(&mut self) -> Option<f64> {
        self.enter()?;
        let res = (|| {
            let base = self.parse_primary()?;
            if matches!(self.peek(), Some(Token::Pow)) {
                self.next();
                let exp = self.parse_unary()?;
                Some(base.powf(exp))
            } else {
                Some(base)
            }
        })();
        self.leave();
        res
    }

    fn parse_unary(&mut self) -> Option<f64> {
        self.enter()?;
        let res = match self.peek() {
            Some(Token::Plus) => {
                self.next();
                self.parse_unary()
            }
            Some(Token::Minus) => {
                self.next();
                Some(-self.parse_unary()?)
            }
            _ => self.parse_power(),
        };
        self.leave();
        res
    }

    fn parse_primary(&mut self) -> Option<f64> {
        self.enter()?;
        let res = match self.next() {
            Some(Token::Num(n)) => Some(n),
            Some(Token::LParen) => {
                let v = self.parse_expr()?;
                match self.next() {
                    Some(Token::RParen) => Some(v),
                    _ => None,
                }
            }
            Some(Token::Ident(name)) => {
                if matches!(self.peek(), Some(Token::LParen)) {
                    self.next();
                    let arg = self.parse_expr()?;
                    match self.next() {
                        Some(Token::RParen) => {}
                        _ => return None,
                    }
                    match name.as_str() {
                        "sqrt" => {
                            if arg < 0.0 {
                                None
                            } else {
                                Some(arg.sqrt())
                            }
                        }
                        "abs" => Some(arg.abs()),
                        "round" => Some(arg.round()),
                        "floor" => Some(arg.floor()),
                        "ceil" => Some(arg.ceil()),
                        "sin" => Some(arg.sin()),
                        "cos" => Some(arg.cos()),
                        "tan" => Some(arg.tan()),
                        "ln" => {
                            if arg <= 0.0 {
                                None
                            } else {
                                Some(arg.ln())
                            }
                        }
                        "log" => {
                            if arg <= 0.0 {
                                None
                            } else {
                                Some(arg.log10())
                            }
                        }
                        _ => None,
                    }
                } else {
                    match name.as_str() {
                        "pi" => Some(std::f64::consts::PI),
                        "e" => Some(std::f64::consts::E),
                        _ => None,
                    }
                }
            }
            _ => None,
        };
        self.leave();
        res
    }
}

fn eval_expr(expr: &str) -> Option<f64> {
    let tokens = tokenize(expr)?;
    if tokens.is_empty() {
        return None;
    }
    let mut parser = Parser {
        tokens,
        pos: 0,
        depth: 0,
    };
    let val = parser.parse_expr()?;
    if parser.pos != parser.tokens.len() {
        return None;
    }
    Some(val)
}

pub fn format_number(val: f64) -> String {
    if !val.is_finite() {
        return "NaN".to_string();
    }
    if val.abs() < 1e-12 {
        return "0".to_string();
    }
    if val.abs() >= 1e15 {
        let s = format!("{:.6e}", val);
        if let Some((mantissa, exp)) = s.split_once('e') {
            let m = mantissa.trim_end_matches('0').trim_end_matches('.');
            return format!("{}e{}", m, exp);
        }
        return s;
    }
    // Round tiny IEEE-754 drift (like 0.1 + 0.2 = 0.30000000000000004)
    let rounded = (val * 1e10).round() / 1e10;
    if (rounded.fract()).abs() < 1e-10 && rounded.abs() < 1e15 {
        return format!("{}", rounded.round() as i64);
    }
    let s = format!("{:.8}", rounded);
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" || trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_arithmetic() {
        assert_eq!(evaluate("2350 * 0.85").unwrap().formatted, "1997.5");
        assert_eq!(evaluate("12,5 * 2 + (10 - 4) / 3").unwrap().formatted, "27");
        assert_eq!(evaluate("0.1 + 0.2").unwrap().formatted, "0.3");
        assert_eq!(evaluate("2 ^ 10").unwrap().formatted, "1024");
        assert_eq!(evaluate("-2^2").unwrap().formatted, "-4");
        assert_eq!(evaluate("(-2)^2").unwrap().formatted, "4");
        assert_eq!(evaluate("2^-2").unwrap().formatted, "0.25");
        assert_eq!(evaluate("2^3^2").unwrap().formatted, "512");
        assert_eq!(evaluate("3*-2^2").unwrap().formatted, "-12");
        assert_eq!(evaluate("sqrt(144) + 8").unwrap().formatted, "20");
    }

    #[test]
    fn test_percentages() {
        assert_eq!(evaluate("15% of 2400").unwrap().formatted, "360");
        assert_eq!(evaluate("15% от 2400").unwrap().formatted, "360");
        assert_eq!(evaluate("2400 - 15%").unwrap().formatted, "2040");
        assert_eq!(evaluate("200 + 25%").unwrap().formatted, "250");
    }

    #[test]
    fn test_units_and_bases() {
        assert_eq!(evaluate("0xff").unwrap().formatted, "255");
        assert_eq!(evaluate("255 to hex").unwrap().formatted, "0xFF");
        assert_eq!(evaluate("10 to bin").unwrap().formatted, "0b1010");
        assert_eq!(evaluate("100 km to mi").unwrap().formatted, "62.13711922 mi");
        assert_eq!(evaluate("2048 mb в gb").unwrap().formatted, "2 GB");
        assert_eq!(evaluate("100 c to f").unwrap().formatted, "212 °F");
    }

    #[test]
    fn test_edge_cases_div_zero_nan_and_deep_nesting() {
        assert!(evaluate("10 / 0").is_none());
        assert!(evaluate("10 % 0").is_none());
        assert!(evaluate("sqrt(-4)").is_none());
        assert!(evaluate("(-1) ^ 0.5").is_none());
        let deep = format!("{}1+1{}", "(".repeat(90), ")".repeat(90));
        assert!(evaluate(&deep).is_none());
    }

    #[test]
    fn test_plain_text_ignored() {
        assert!(evaluate("12345").is_none());
        assert!(evaluate("hello world").is_none());
        assert!(evaluate("https://example.com/a+b").is_none());
    }
}
