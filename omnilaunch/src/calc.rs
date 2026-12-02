//! 算术表达式求值。
//!
//! 自己写递归下降解析器,不用 `eval` 类方案:
//! - 没有可用的安全 eval(引 rhai/lua 会让二进制大几百 KB)
//! - 用户会输入任意文本,必须能**快速失败**而不是抛异常
//!
//! 支持:
//! - 四则运算 `+ - * /`,以及取模 `%`、幂 `^`
//! - 括号
//! - 一元负号
//! - 百分号后缀(`200*15%` → 30)
//! - 千分位分隔符(`1,000+2`)
//! - 常用数学函数 `sqrt sin cos tan log ln abs floor ceil round`
//! - 常量 `pi e`
//! - 中文单位后缀 `万` `亿`(`3万+2万`)
//!
//! 不支持 `eval` 能做的任何"危险"操作 —— 这里根本没有标识符求值,
//! 函数名是白名单,未知名直接报错。

/// 求值结果。
#[derive(Debug, Clone, PartialEq)]
pub struct CalcResult {
    /// 数值
    pub value: f64,
    /// 格式化后的展示文本(整数不带小数点,大数带千分位)
    pub display: String,
}

/// 求值错误。带位置,便于 UI 高亮。
#[derive(Debug, Clone, PartialEq)]
pub struct CalcError {
    pub message: String,
    pub pos: usize,
}

impl std::fmt::Display for CalcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (位置 {})", self.message, self.pos)
    }
}

/// 判断一段文本是否"看起来是算术表达式"。
///
/// 前端用它决定要不要显示计算结果 —— 用户输入 `abc` 时不该显示"表达式错误",
/// 而应该什么都不显示。
pub fn looks_like_math(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    // 必须包含数字和运算符之一
    let has_digit = t.chars().any(|c| c.is_ascii_digit() || is_cjk_digit(c));
    let has_op = t.chars().any(|c| "+-*/%^×÷(".contains(c));
    has_digit && has_op
}

fn is_cjk_digit(c: char) -> bool {
    matches!(c, '零' | '一' | '二' | '三' | '四' | '五' | '六' | '七' | '八' | '九' | '十')
}

/// 解析并求值。
pub fn eval(input: &str) -> Result<CalcResult, CalcError> {
    let normalized = normalize(input);
    let tokens = tokenize(&normalized)?;
    if tokens.is_empty() {
        return Err(CalcError {
            message: "空表达式".into(),
            pos: 0,
        });
    }

    let mut p = Parser {
        tokens,
        pos: 0,
        raw_pos: 0,
    };
    let value = p.parse_expr()?;

    if p.pos < p.tokens.len() {
        return Err(CalcError {
            message: format!("多余的输入: {:?}", p.tokens[p.pos].text),
            pos: p.tokens[p.pos].at,
        });
    }

    if !value.is_finite() {
        return Err(CalcError {
            message: if value.is_nan() {
                "结果不是有效数字".into()
            } else {
                "结果溢出".into()
            },
            pos: 0,
        });
    }

    // 对 value 本身做一次精度修正。
    //
    // 为什么:0.1+0.2 产出 0.30000000000000004,display 修好了但
    // `value` 还是原值,调用方(比如计算器面板)拿到的仍是脏数字。
    // 修 value 后 display 自然也对。
    let value = snap_to_clean(value);

    Ok(CalcResult {
        display: format_number(value),
        value,
    })
}

/// 归一化:全角转半角、常见符号替换、去千分位。
fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            // 中文/全角运算符
            '×' | '＊' => out.push('*'),
            '÷' | '／' => out.push('/'),
            '＋' => out.push('+'),
            '－' | '−' | '–' => out.push('-'),
            '（' => out.push('('),
            '）' => out.push(')'),
            '％' => out.push('%'),
            '，' => out.push(','),
            // 千分位:数字之间的逗号直接吞掉
            ',' => {
                let prev_digit = out.chars().last().map(|c| c.is_ascii_digit()).unwrap_or(false);
                let next_digit = chars
                    .peek()
                    .map(|&c| c.is_ascii_digit())
                    .unwrap_or(false);
                if prev_digit && next_digit {
                    // 跳过
                } else {
                    out.push(',');
                }
            }
            // 全角数字
            '０'..='９' => {
                let d = (c as u32 - '０' as u32) as u8;
                out.push((b'0' + d) as char);
            }
            // 中文单位
            '万' => out.push_str("*10000"),
            '亿' => out.push_str("*100000000"),
            _ => out.push(c),
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Func(&'static str),
    Const(&'static str),
    Op(char),
    LParen,
    RParen,
    Percent,
}

#[derive(Debug, Clone)]
struct Token {
    tok: Tok,
    text: String,
    at: usize,
}

fn tokenize(s: &str) -> Result<Vec<Token>, CalcError> {
    let mut out = Vec::new();
    let bytes: Vec<char> = s.chars().collect();
    let mut i = 0;

    while i < bytes.len() {
        let c = bytes[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }

        let at = i;

        // 数字(含小数与科学计数法)
        if c.is_ascii_digit() || (c == '.' && bytes.get(i + 1).map(|d| d.is_ascii_digit()).unwrap_or(false)) {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == '.') {
                i += 1;
            }
            // 科学计数法 e/E
            if i < bytes.len() && (bytes[i] == 'e' || bytes[i] == 'E') {
                let save = i;
                i += 1;
                if i < bytes.len() && (bytes[i] == '+' || bytes[i] == '-') {
                    i += 1;
                }
                if i < bytes.len() && bytes[i].is_ascii_digit() {
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                } else {
                    i = save; // 不是科学计数法,回退
                }
            }
            let text: String = bytes[start..i].iter().collect();
            let v: f64 = text.parse().map_err(|_| CalcError {
                message: format!("无法解析数字 `{text}`"),
                pos: at,
            })?;
            out.push(Token {
                tok: Tok::Num(v),
                text,
                at,
            });
            continue;
        }

        // 标识符:函数名或常量
        if c.is_alphabetic() {
            let start = i;
            while i < bytes.len() && (bytes[i].is_alphanumeric() || bytes[i] == '_') {
                i += 1;
            }
            let word: String = bytes[start..i].iter().collect();
            let w = word.to_ascii_lowercase();
            let tok = match w.as_str() {
                "sqrt" => Some(Tok::Func("sqrt")),
                "sin" => Some(Tok::Func("sin")),
                "cos" => Some(Tok::Func("cos")),
                "tan" => Some(Tok::Func("tan")),
                "log" => Some(Tok::Func("log")),
                "ln" => Some(Tok::Func("ln")),
                "abs" => Some(Tok::Func("abs")),
                "floor" => Some(Tok::Func("floor")),
                "ceil" => Some(Tok::Func("ceil")),
                "round" => Some(Tok::Func("round")),
                "pi" => Some(Tok::Const("pi")),
                "e" => Some(Tok::Const("e")),
                _ => None,
            };
            match tok {
                Some(t) => out.push(Token {
                    tok: t,
                    text: word,
                    at,
                }),
                None => {
                    return Err(CalcError {
                        message: format!("未知的符号 `{word}`"),
                        pos: at,
                    })
                }
            }
            continue;
        }

        let tok = match c {
            '+' | '-' | '*' | '/' | '^' => Tok::Op(c),
            '(' => Tok::LParen,
            ')' => Tok::RParen,
            '%' => Tok::Percent,
            _ => {
                return Err(CalcError {
                    message: format!("无法识别的字符 `{c}`"),
                    pos: at,
                })
            }
        };
        out.push(Token {
            tok,
            text: c.to_string(),
            at,
        });
        i += 1;
    }
    Ok(out)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    #[allow(dead_code)]
    raw_pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.pos).map(|t| &t.tok)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.tokens.get(self.pos).map(|t| t.tok.clone());
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn err(&self, msg: impl Into<String>) -> CalcError {
        CalcError {
            message: msg.into(),
            pos: self.tokens.get(self.pos).map(|t| t.at).unwrap_or(0),
        }
    }

    /// 加减(含同优先级的取模)
    fn parse_expr(&mut self) -> Result<f64, CalcError> {
        let mut left = self.parse_term()?;
        loop {
            match self.peek() {
                Some(Tok::Op('+')) => {
                    self.next();
                    left += self.parse_term()?;
                }
                Some(Tok::Op('-')) => {
                    self.next();
                    left -= self.parse_term()?;
                }
                _ => break,
            }
        }
        Ok(left)
    }

    /// 乘除(含取模,它们优先级相同)
    fn parse_term(&mut self) -> Result<f64, CalcError> {
        let mut left = self.parse_unary()?;
        loop {
            match self.peek() {
                Some(Tok::Op('*')) => {
                    self.next();
                    left *= self.parse_unary()?;
                }
                Some(Tok::Op('/')) => {
                    self.next();
                    let r = self.parse_unary()?;
                    if r == 0.0 {
                        return Err(self.err("除以零"));
                    }
                    left /= r;
                }
                Some(Tok::Percent) => {
                    // `%` 有两种含义,tokenizer 统一产出 `Tok::Percent`:
                    // - 二元取模 `10 % 3`  → 这里处理
                    // - 一元百分号 `15%`   → parse_atom 的后缀逻辑处理
                    //
                    // 到达这里说明 parse_atom 已经判定
                    // "后面跟着数字/括号,是取模",把 `%` 留下了。
                    // (之前这里的模式写成 `Tok::Op('%')`,
                    //  而 tokenizer 从不产出那个变体,导致取模永远走不到 —— 死代码。)
                    self.next();
                    let r = self.parse_unary()?;
                    if r == 0.0 {
                        return Err(self.err("取模零"));
                    }
                    left %= r;
                }
                _ => break,
            }
        }
        Ok(left)
    }

    /// 一元负号 / 幂 / 百分号后缀
    fn parse_unary(&mut self) -> Result<f64, CalcError> {
        match self.peek() {
            Some(Tok::Op('-')) => {
                self.next();
                let v = self.parse_unary()?;
                Ok(-v)
            }
            Some(Tok::Op('+')) => {
                self.next();
                self.parse_unary()
            }
            _ => self.parse_power(),
        }
    }

    /// 幂(右结合)
    fn parse_power(&mut self) -> Result<f64, CalcError> {
        let base = self.parse_atom()?;
        if matches!(self.peek(), Some(Tok::Op('^'))) {
            self.next();
            let exp = self.parse_unary()?; // 右结合
            return Ok(base.powf(exp));
        }
        Ok(base)
    }

    /// 原子:数字 / 常量 / 函数调用 / 括号
    fn parse_atom(&mut self) -> Result<f64, CalcError> {
        // 百分号后缀:数字后紧跟 % → 除以 100
        // 例:`200*15%` = 30。只处理"值后紧跟 %"的那一种。
        let mut value = match self.next() {
            Some(Tok::Num(v)) => v,
            Some(Tok::Const("pi")) => std::f64::consts::PI,
            Some(Tok::Const("e")) => std::f64::consts::E,
            Some(Tok::Const(other)) => {
                return Err(self.err(format!("未知常量 `{other}`")));
            }
            Some(Tok::LParen) => {
                let v = self.parse_expr()?;
                match self.next() {
                    Some(Tok::RParen) => v,
                    _ => return Err(self.err("缺少右括号")),
                }
            }
            Some(Tok::Func(name)) => {
                // 函数后必须跟括号(允许 `sqrt 16` 这种无括号写法)
                let arg = if matches!(self.peek(), Some(Tok::LParen)) {
                    self.next();
                    let v = self.parse_expr()?;
                    match self.next() {
                        Some(Tok::RParen) => v,
                        _ => return Err(self.err("缺少右括号")),
                    }
                } else {
                    self.parse_unary()?
                };
                apply_func(name, arg)?
            }
            Some(Tok::Op(op)) => {
                return Err(self.err(format!("运算符 `{op}` 位置不对")));
            }
            Some(Tok::RParen) => return Err(self.err("多余的右括号")),
            Some(Tok::Percent) => return Err(self.err("百分号位置不对")),
            None => return Err(self.err("表达式不完整")),
        };

        // ---- 后缀百分号 vs 二元取模 ----
        //
        // `50%`   → 0.5        (后缀,后面没有了)
        // `10%3`  → 1          (取模,后面跟数字)
        // `200*15%` → 30       (后缀,后面是运算符或结尾)
        //
        // 之前无条件把 `%` 当后缀吞掉,导致 `10%3` 报"多余的输入 3"。
        // 判据是**看下一个 token 是不是数字**。
        //
        // 注意不能看"是否紧跟 `(`" —— `10%(3)` 应该是取模,但
        // 数学上这种写法没人用,不做特殊处理。
        while matches!(self.peek(), Some(Tok::Percent)) {
            // 前瞻:下一个是数字 → 这是取模,交给 parse_term 处理
            if matches!(
                self.tokens.get(self.pos + 1).map(|t| &t.tok),
                Some(Tok::Num(_)) | Some(Tok::Const(_)) | Some(Tok::LParen)
            ) {
                break;
            }
            self.next();
            value /= 100.0;
        }

        Ok(value)
    }
}

fn apply_func(name: &str, x: f64) -> Result<f64, CalcError> {
    Ok(match name {
        "sqrt" => {
            if x < 0.0 {
                return Err(CalcError {
                    message: "负数不能开平方".into(),
                    pos: 0,
                });
            }
            x.sqrt()
        }
        "sin" => x.sin(),
        "cos" => x.cos(),
        "tan" => x.tan(),
        "log" => {
            if x <= 0.0 {
                return Err(CalcError {
                    message: "对数参数必须为正".into(),
                    pos: 0,
                });
            }
            x.log10()
        }
        "ln" => {
            if x <= 0.0 {
                return Err(CalcError {
                    message: "对数参数必须为正".into(),
                    pos: 0,
                });
            }
            x.ln()
        }
        "abs" => x.abs(),
        "floor" => x.floor(),
        "ceil" => x.ceil(),
        "round" => x.round(),
        _ => {
            return Err(CalcError {
                message: format!("未知函数 `{name}`"),
                pos: 0,
            })
        }
    })
}

/// 消除浮点表示误差。
///
/// `0.1 + 0.2` 在 IEEE 754 下是 `0.30000000000000004`。
/// 用户不该看到这个。做法是四舍五入到 12 位有效数字 ——
/// 这足够覆盖任何日常计算,又不会真的丢掉精度
/// (12 位有效数字远超 double 在实际计算中的有效精度)。
///
/// 不用 `format!("{:.10}").parse()`:那个对 1e20 这种大数会产出
/// `100000000000000000000`,反而引入误差。
fn snap_to_clean(v: f64) -> f64 {
    if !v.is_finite() || v == 0.0 {
        return v;
    }
    let mag = v.abs().log10().floor() as i32;
    // 保留 12 位有效数字
    let decimals = (12 - mag - 1).clamp(0, 15) as u32;
    let factor = 10f64.powi(decimals as i32);
    let snapped = (v * factor).round() / factor;
    // 只在修正幅度很小时采用,避免把真正的小数精度抹掉
    if (snapped - v).abs() < v.abs() * 1e-9 {
        snapped
    } else {
        v
    }
}

/// 数字格式化:整数不带小数点,大数加千分位,小数保留最多 10 位有效数字。
fn format_number(v: f64) -> String {
    // 精度已由 eval 里的 snap_to_clean 处理,这里只负责格式化
    let rounded = v;

    if rounded == rounded.trunc() && rounded.abs() < 1e15 {
        // 整数
        let i = rounded as i64;
        return add_thousands(&i.to_string());
    }

    // 小数:去掉尾随零
    let s = format!("{rounded:.10}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    let (int_part, frac) = match s.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (s, None),
    };
    // 负数时 int_part 带 '-' 号,千分位要跳过符号位
    let (sign, digits) = if let Some(stripped) = int_part.strip_prefix('-') {
        ("-", stripped)
    } else {
        ("", int_part)
    };
    let int_fmt = add_thousands(digits);
    match frac {
        Some(f) => format!("{sign}{int_fmt}.{f}"),
        None => format!("{sign}{int_fmt}"),
    }
}

fn add_thousands(digits: &str) -> String {
    let b: Vec<char> = digits.chars().collect();
    let mut out = String::with_capacity(b.len() + b.len() / 3);
    for (i, c) in b.iter().enumerate() {
        if i > 0 && (b.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(*c);
    }
    out
}

/// 把展示文本里的千分位去掉,得到可以直接复制的数字串。
///
/// ## 为什么要这个
///
/// 展示和复制是两个需求:
/// - 展示:`1,024` 读起来清楚
/// - 复制:`1024` 才能粘到 Excel / 计算器 / 命令行
///
/// 把 `1,024` 粘进 Excel 会被识别成**文本**,求和时直接跳过 ——
/// 用户得手动改成数字格式,很烦。
///
/// 只去掉数字中间的逗号,负号、小数点、科学计数法原样保留。
pub fn plain_number(display: &str) -> String {
    if display.is_empty() {
        return String::new();
    }

    let bytes = display.as_bytes();
    let mut out = String::with_capacity(display.len());
    for (i, ch) in display.char_indices() {
        if ch == ',' {
            // 只在"数字,数字"的形态下删除。
            // 避免误伤理论上可能出现的其他逗号(当前不会出现,
            // 但防御性处理)。
            let prev_digit = i > 0 && bytes[i - 1].is_ascii_digit();
            let next_digit = bytes.get(i + 1).is_some_and(|b| b.is_ascii_digit());
            if prev_digit && next_digit {
                continue;
            }
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> f64 {
        eval(s).unwrap_or_else(|e| panic!("`{s}` 求值失败: {e}")).value
    }
    fn d(s: &str) -> String {
        eval(s).unwrap_or_else(|e| panic!("`{s}` 求值失败: {e}")).display
    }

    #[test]
    fn four_operations() {
        assert_eq!(v("1+2"), 3.0);
        assert_eq!(v("10-3"), 7.0);
        assert_eq!(v("6*7"), 42.0);
        assert_eq!(v("100/4"), 25.0);
    }

    #[test]
    fn operator_precedence() {
        assert_eq!(v("2+3*4"), 14.0);
        assert_eq!(v("(2+3)*4"), 20.0);
        assert_eq!(v("2*3+4*5"), 26.0);
        assert_eq!(v("10-2-3"), 5.0); // 左结合
        assert_eq!(v("100/5/2"), 10.0);
    }

    #[test]
    fn unary_minus() {
        assert_eq!(v("-5+3"), -2.0);
        assert_eq!(v("3*-2"), -6.0);
        assert_eq!(v("-(2+3)"), -5.0);
        assert_eq!(v("--5"), 5.0);
    }

    #[test]
    fn power_is_right_associative() {
        assert_eq!(v("2^3"), 8.0);
        assert_eq!(v("2^3^2"), 512.0); // 2^(3^2) = 512,不是 (2^3)^2=64
        assert_eq!(v("2^(-1)"), 0.5);
    }

    #[test]
    fn percentage_suffix() {
        assert_eq!(v("200*15%"), 30.0);
        assert_eq!(v("50%"), 0.5);
        assert_eq!(v("100+10%"), 100.1); // 后缀只作用于紧邻的数
    }

    #[test]
    fn modulo() {
        assert_eq!(v("10%3"), 1.0);
        assert_eq!(v("17 % 5"), 2.0);
    }

    /// 用户最高频的失败点:中文输入法打出的全角符号
    #[test]
    fn full_width_symbols() {
        assert_eq!(v("1＋2"), 3.0);
        assert_eq!(v("6×7"), 42.0);
        assert_eq!(v("100÷4"), 25.0);
        assert_eq!(v("（2＋3）×4"), 20.0);
        assert_eq!(v("１０＋２０"), 30.0);
    }

    #[test]
    fn thousands_separator() {
        assert_eq!(v("1,000+2,500"), 3500.0);
        assert_eq!(d("1000+2500"), "3,500");
    }

    #[test]
    fn chinese_units() {
        assert_eq!(v("3万+2万"), 50000.0);
        assert_eq!(v("1.5亿"), 150000000.0);
    }

    #[test]
    fn functions() {
        assert_eq!(v("sqrt(16)"), 4.0);
        assert_eq!(v("sqrt 25"), 5.0);
        assert_eq!(v("abs(-7)"), 7.0);
        assert_eq!(v("floor(3.7)"), 3.0);
        assert_eq!(v("round(3.5)"), 4.0);
        assert!((v("sin(0)")).abs() < 1e-12);
        assert!((v("log(1000)") - 3.0).abs() < 1e-12);
    }

    #[test]
    fn constants() {
        assert!((v("pi") - std::f64::consts::PI).abs() < 1e-12);
        assert!((v("2*pi") - 2.0 * std::f64::consts::PI).abs() < 1e-12);
    }

    /// 浮点误差必须被消掉,否则用户看到 0.30000000000000004
    #[test]
    fn float_precision() {
        assert_eq!(d("0.1+0.2"), "0.3");
        assert_eq!(d("1.1*3"), "3.3");
        assert_eq!(v("0.1+0.2"), 0.3);
    }

    #[test]
    fn division_by_zero_errors() {
        assert!(eval("1/0").is_err());
        assert!(eval("5%0").is_err());
    }

    #[test]
    fn syntax_errors_are_reported() {
        assert!(eval("1+").is_err());
        assert!(eval("(1+2").is_err());
        assert!(eval("1+2)").is_err());
        assert!(eval("1++*2").is_err());
        assert!(eval("abc+1").is_err());
        assert!(eval("").is_err());
    }

    /// 用户输入普通文字时不该被当成表达式
    #[test]
    fn looks_like_math_filters_plain_text() {
        assert!(looks_like_math("1+2"));
        assert!(looks_like_math("2*3"));
        assert!(looks_like_math("(1+2)"));
        assert!(looks_like_math("1,000+5"));

        assert!(!looks_like_math("hello"));
        assert!(!looks_like_math("微信"));
        assert!(!looks_like_math(""));
        assert!(!looks_like_math("123")); // 纯数字不触发计算
        assert!(!looks_like_math("a-b")); // 无数字
    }

    #[test]
    fn large_number_formatting() {
        assert_eq!(d("999*999"), "998,001");
        assert_eq!(d("1000000*2"), "2,000,000");
        assert_eq!(d("-1234-1"), "-1,235");
    }

    #[test]
    fn plain_number_strips_thousands_separator() {
        assert_eq!(plain_number("1,024"), "1024");
        assert_eq!(plain_number("2,000,000"), "2000000");
        assert_eq!(plain_number("-1,235"), "-1235");
        assert_eq!(plain_number("998,001"), "998001");
        // 小数、科学计数法原样保留
        assert_eq!(plain_number("0.3333333333"), "0.3333333333");
        assert_eq!(plain_number("1e20"), "1e20");
        assert_eq!(plain_number("42"), "42");
        assert_eq!(plain_number(""), "");
    }

    /// 复制值必须能被解析回同样的数字。
    ///
    /// 这是"粘到 Excel 能求和"的契约。
    #[test]
    fn plain_number_roundtrips() {
        for input in ["1000+24", "999*999", "2^20", "-1234-1", "3.5*2"] {
            let r = eval(input).unwrap();
            let plain = plain_number(&r.display);
            let parsed: f64 = plain.parse().unwrap_or_else(|_| {
                panic!("{plain:?} 不能被解析成数字(来自 {input})")
            });
            assert!(
                (parsed - r.value).abs() < 1e-6,
                "{input} → display={} plain={plain} parsed={parsed} value={}",
                r.display,
                r.value
            );
        }
    }

    #[test]
    fn decimals_keep_significant_digits() {
        assert_eq!(d("1/3"), "0.3333333333");
        assert_eq!(d("22/7"), "3.1428571429");
    }
}
