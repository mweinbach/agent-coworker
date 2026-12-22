//! The small formulas that PowerPoint writes for positions and sizes, such as `1+#ppt_h/2`.

/// Deeper or longer formulas are not evaluated.
const MAX_DEPTH: usize = 32;
const MAX_LENGTH: usize = 2_000;

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f32),
    Name(String),
    Sign(char),
}

/// A formula that has been read. Its names get their values when it is evaluated.
#[derive(Debug, Clone, PartialEq)]
pub struct Formula(Node);

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Number(f32),
    Name(String),
    Negative(Box<Node>),
    Two(char, Box<Node>, Box<Node>),
    Call(String, Vec<Node>),
}

fn tokens(source: &str) -> Option<Vec<Token>> {
    let mut out = Vec::new();
    let mut rest = source.trim();
    while let Some(c) = rest.chars().next() {
        let length = |keep: fn(char) -> bool| {
            rest.char_indices()
                .skip(1)
                .find(|(_, c)| !keep(*c))
                .map_or(rest.len(), |(at, _)| at)
        };
        let size = if c.is_ascii_digit() || c == '.' {
            let mut size = length(|c| c.is_ascii_digit() || c == '.');
            // An exponent such as 1.5e-3.
            let tail = &rest.as_bytes()[size..];
            if tail.first().is_some_and(|b| matches!(b, b'e' | b'E')) {
                let sign = usize::from(tail.get(1).is_some_and(|b| matches!(b, b'+' | b'-')));
                let digits = tail[1 + sign..].iter().take_while(|b| b.is_ascii_digit());
                let digits = digits.count();
                if digits > 0 {
                    size += 1 + sign + digits;
                }
            }
            out.push(Token::Number(rest[..size].parse().ok()?));
            size
        } else if c.is_ascii_alphabetic() || matches!(c, '#' | '$') {
            let size = length(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'));
            out.push(Token::Name(rest[..size].to_ascii_lowercase()));
            size
        } else if "+-*/^%(),".contains(c) {
            out.push(Token::Sign(c));
            1
        } else {
            return None;
        };
        rest = rest[size..].trim_start();
    }
    Some(out)
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
}

impl Parser {
    fn take(&mut self, signs: &str) -> Option<char> {
        match self.tokens.get(self.at) {
            Some(Token::Sign(c)) if signs.contains(*c) => {
                self.at += 1;
                Some(*c)
            }
            _ => None,
        }
    }

    fn sum(&mut self, depth: usize) -> Option<Node> {
        let mut left = self.product(depth)?;
        while let Some(sign) = self.take("+-") {
            left = Node::Two(sign, Box::new(left), Box::new(self.product(depth)?));
        }
        Some(left)
    }

    fn product(&mut self, depth: usize) -> Option<Node> {
        let mut left = self.signed(depth)?;
        while let Some(sign) = self.take("*/%") {
            left = Node::Two(sign, Box::new(left), Box::new(self.signed(depth)?));
        }
        Some(left)
    }

    fn signed(&mut self, depth: usize) -> Option<Node> {
        let mut is_negative = false;
        while let Some(sign) = self.take("+-") {
            is_negative ^= sign == '-';
        }
        let mut value = self.value(depth)?;
        if self.take("^").is_some() {
            let power = self.signed(depth.checked_sub(1)?)?;
            value = Node::Two('^', Box::new(value), Box::new(power));
        }
        Some(if is_negative {
            Node::Negative(Box::new(value))
        } else {
            value
        })
    }

    fn value(&mut self, depth: usize) -> Option<Node> {
        let depth = depth.checked_sub(1)?;
        if self.take("(").is_some() {
            let inner = self.sum(depth)?;
            self.take(")")?;
            return Some(inner);
        }
        let token = self.tokens.get(self.at)?.clone();
        self.at += 1;
        match token {
            Token::Number(n) => Some(Node::Number(n)),
            Token::Name(name) if self.take("(").is_some() => {
                let mut values = vec![self.sum(depth)?];
                while self.take(",").is_some() {
                    values.push(self.sum(depth)?);
                }
                self.take(")")?;
                Some(Node::Call(name, values))
            }
            Token::Name(name) => Some(Node::Name(name)),
            Token::Sign(_) => None,
        }
    }
}

impl Formula {
    /// `None` when it is not a formula this code knows.
    pub fn read(source: &str) -> Option<Self> {
        if source.len() > MAX_LENGTH {
            return None;
        }
        let mut parser = Parser {
            tokens: tokens(source)?,
            at: 0,
        };
        let node = parser.sum(MAX_DEPTH)?;
        (parser.at == parser.tokens.len()).then_some(Self(node))
    }

    /// The value, with `names` giving what `#ppt_x`, `$`, and the like stand for.
    pub fn value(&self, names: &dyn Fn(&str) -> Option<f32>) -> Option<f32> {
        value(&self.0, names).filter(|v| v.is_finite())
    }
}

fn value(node: &Node, names: &dyn Fn(&str) -> Option<f32>) -> Option<f32> {
    Some(match node {
        Node::Number(n) => *n,
        Node::Name(name) => match name.as_str() {
            "pi" => std::f32::consts::PI,
            "e" => std::f32::consts::E,
            _ => names(name)?,
        },
        Node::Negative(inner) => -value(inner, names)?,
        Node::Two(sign, a, b) => {
            let (a, b) = (value(a, names)?, value(b, names)?);
            match sign {
                '+' => a + b,
                '-' => a - b,
                '*' => a * b,
                '/' => a / b,
                '%' => a % b,
                _ => a.powf(b),
            }
        }
        Node::Call(name, values) => {
            let a = value(values.first()?, names)?;
            let b = values.get(1).and_then(|b| value(b, names));
            match name.as_str() {
                "abs" => a.abs(),
                "acos" => a.acos(),
                "asin" => a.asin(),
                "atan" => a.atan(),
                "ceil" => a.ceil(),
                "cos" => a.cos(),
                "cosh" => a.cosh(),
                "deg" => a.to_degrees(),
                "exp" => a.exp(),
                "floor" => a.floor(),
                "ln" => a.ln(),
                "max" => a.max(b?),
                "min" => a.min(b?),
                "rad" => a.to_radians(),
                "sin" => a.sin(),
                "sinh" => a.sinh(),
                "sqrt" => a.sqrt(),
                "tan" => a.tan(),
                "tanh" => a.tanh(),
                // A new number for every frame would only flicker.
                "rand" => a / 2.0,
                _ => return None,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(source: &str) -> Option<f32> {
        Formula::read(source)?.value(&|name| match name {
            "#ppt_x" => Some(0.25),
            "#ppt_h" => Some(0.5),
            "$" => Some(0.5),
            _ => None,
        })
    }

    #[test]
    fn formulas_that_powerpoint_writes_are_evaluated() {
        let near = |source: &str, wanted: f32| {
            let got = of(source).unwrap_or_else(|| panic!("no value for {source}"));
            assert!((got - wanted).abs() < 1e-4, "{source} is {got}");
        };
        near("1+#ppt_h/2", 1.25);
        near("#ppt_x-.5", -0.25);
        near("0-#ppt_h/2", -0.25);
        near("-2^2", -4.0);
        near("2*(3+4)%5", 4.0);
        near("#ppt_x+(cos(-2*pi*(1-$))*-#ppt_x)*(1-$)", 0.375);
        near("max(1, 2)+1.5e-1", 2.15);
    }

    #[test]
    fn broken_formulas_have_no_value() {
        for source in [
            "", "1+", "(1", "ppt_z", "1/0", "nope(1)", "1 2", "\u{e9}", "max(1)",
        ] {
            assert_eq!(of(source), None, "{source}");
        }
        assert_eq!(of(&"(".repeat(1_000)), None);
        assert_eq!(of(&"-".repeat(1_900)), None);
        assert_eq!(of(&"2^".repeat(900)), None);
    }
}
