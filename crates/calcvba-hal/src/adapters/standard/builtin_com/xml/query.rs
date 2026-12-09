//! `selectNodes` and `selectSingleNode`: XPath 1.0, and the XSLPattern language that MSXML 3.0
//! starts with.

use std::collections::HashMap;

use super::dom::{Kind, Node, descendants, local_name, prefix, string_value};
use super::parse::{is_name_char, is_name_start};

/// The document and how a query reads it.
#[derive(Clone, Copy)]
pub(super) struct Source<'n> {
    pub nodes: &'n [Node],
    /// XPath; XSLPattern otherwise, where `[n]` counts from 0 and a comparison looks at the
    /// first node only (Excel, portable-host-shm1 xml1).
    pub xpath: bool,
    /// `SelectionNamespaces`.
    pub namespaces: &'n [(String, String)],
}

/// The nodes `query` selects from `context`, in document order. An error has MSXML's text, or
/// none for a query that is not understood here.
pub(super) fn select(
    source: Source<'_>,
    context: usize,
    query: &str,
) -> Result<Vec<usize>, Option<String>> {
    let chars: Vec<char> = query.chars().collect();
    let no_nodes = if source.xpath {
        "Expression must evaluate to a node-set."
    } else {
        "Expression does not return a DOM node."
    };
    if chars.iter().all(|c| c.is_whitespace()) {
        return Err(Some(marked(&chars, no_nodes, chars.len(), chars.len())));
    }
    let mut parser = Parser {
        chars,
        at: 0,
        xpath: source.xpath,
        depth: 0,
        prefixes: Vec::new(),
        error: None,
    };
    let Some(expression) = parser.whole() else {
        return Err(parser.error);
    };
    if source.xpath
        && let Some(prefix) = parser
            .prefixes
            .iter()
            .find(|prefix| source.namespace(prefix).is_none())
    {
        return Err(Some(format!(
            "Reference to undeclared namespace prefix: '{prefix}'.\r\n"
        )));
    }
    let focus = Focus {
        node: context,
        position: 1,
        size: 1,
    };
    match source.evaluate(&expression, focus).ok_or(None)? {
        Value::Nodes(nodes) => Ok(source.ordered(nodes)),
        _ => Err(Some(marked(&parser.chars, no_nodes, 0, parser.chars.len()))),
    }
}

/// An error's text: what is wrong, and the query with the wrong part marked (Excel,
/// portable-host-cpa1 c6b).
fn marked(query: &[char], text: &str, start: usize, end: usize) -> String {
    let part = |range: &[char]| range.iter().collect::<String>();
    let arrow = if start == end { "" } else { "-->" };
    format!(
        "{text}\r\n\n{}{arrow}{}<--{}",
        part(&query[..start]),
        part(&query[start..end]),
        part(&query[end..])
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Operator {
    Or,
    And,
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
    Add,
    Subtract,
    Multiply,
    Divide,
    Modulo,
}

enum Expression {
    Binary(Operator, Box<Expression>, Box<Expression>),
    Union(Box<Expression>, Box<Expression>),
    Negate(Box<Expression>),
    Literal(String),
    Number(f64),
    Call(String, Vec<Expression>),
    /// A location path, from the root or (with `start`) from what an expression gives.
    Path {
        root: bool,
        start: Option<Box<Expression>>,
        steps: Vec<Step>,
    },
    Filter(Box<Expression>, Vec<Expression>),
}

#[derive(Clone, Copy, PartialEq)]
enum Axis {
    Ancestor,
    AncestorOrSelf,
    Attribute,
    Child,
    Descendant,
    DescendantOrSelf,
    Following,
    FollowingSibling,
    Parent,
    Preceding,
    PrecedingSibling,
    SelfNode,
}

enum Test {
    /// Any element (on the attribute axis any attribute).
    Any,
    /// `prefix:*`.
    Prefix(String),
    Name(String),
    Text,
    Comment,
    Instruction(Option<String>),
    Node,
}

struct Step {
    axis: Axis,
    test: Test,
    predicates: Vec<Expression>,
}

impl Step {
    fn plain(axis: Axis, test: Test) -> Self {
        Self {
            axis,
            test,
            predicates: Vec::new(),
        }
    }
}

struct Parser {
    chars: Vec<char>,
    at: usize,
    xpath: bool,
    /// How deep expressions nest, so that a query cannot exhaust the stack.
    depth: usize,
    /// The namespace prefixes of the names.
    prefixes: Vec<String>,
    /// Why this is no query, in MSXML's words.
    error: Option<String>,
}

const DEEPEST: usize = 64;

/// The functions of XPath 1.0 and the methods of XSLPattern.
const FUNCTIONS: [&str; 27] = [
    "boolean",
    "ceiling",
    "concat",
    "contains",
    "count",
    "false",
    "floor",
    "id",
    "lang",
    "last",
    "local-name",
    "name",
    "namespace-uri",
    "normalize-space",
    "not",
    "number",
    "position",
    "round",
    "starts-with",
    "string",
    "string-length",
    "substring",
    "substring-after",
    "substring-before",
    "sum",
    "translate",
    "true",
];
const METHODS: [&str; 14] = [
    "ancestor",
    "attribute",
    "cdata",
    "context",
    "date",
    "element",
    "end",
    "id",
    "index",
    "nodeName",
    "nodeType",
    "not",
    "number",
    "value",
];

impl Parser {
    /// The whole query.
    fn whole(&mut self) -> Option<Expression> {
        let expression = self.or()?;
        self.spaces();
        if self.at < self.chars.len() {
            return self.expected("eof");
        }
        Some(expression)
    }

    /// Where the token that comes next ends.
    fn token_end(&mut self) -> usize {
        self.spaces();
        let start = self.at;
        let end = if self.name().is_some() {
            self.at
        } else if self.starts_with("//") || self.starts_with("..") {
            start + 2
        } else {
            self.chars.len().min(start + 1)
        };
        self.at = start;
        end
    }

    /// Fails for want of `token`.
    fn expected<T>(&mut self, token: &str) -> Option<T> {
        let end = self.token_end();
        let found: String = self.chars[self.at..end].iter().collect();
        let found = if found.is_empty() { "eof" } else { &found };
        let text = format!("Expected token '{token}' found '{found}'.");
        self.error = Some(marked(&self.chars, &text, self.at, end));
        None
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn spaces(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.at += 1;
        }
    }

    fn starts_with(&self, text: &str) -> bool {
        text.chars()
            .enumerate()
            .all(|(index, c)| self.chars.get(self.at + index) == Some(&c))
    }

    /// Takes `text` if it comes next.
    fn take(&mut self, text: &str) -> bool {
        self.spaces();
        let found = self.starts_with(text);
        if found {
            self.at += text.chars().count();
        }
        found
    }

    /// Takes an operator that is a word, or in XSLPattern `$word$`.
    fn take_word(&mut self, word: &str) -> bool {
        self.spaces();
        if !self.xpath && self.take(&format!("${word}$")) {
            return true;
        }
        let end = self.at + word.len();
        if !matches!(word, "or" | "and" | "div" | "mod")
            || !self.starts_with(word)
            || self.chars.get(end).copied().is_some_and(is_name_char)
        {
            return false;
        }
        self.at = end;
        true
    }

    fn or(&mut self) -> Option<Expression> {
        self.depth += 1;
        if self.depth > DEEPEST {
            return None;
        }
        let mut left = self.and()?;
        while self.take_word("or") {
            left = Expression::Binary(Operator::Or, Box::new(left), Box::new(self.and()?));
        }
        self.depth -= 1;
        Some(left)
    }

    fn and(&mut self) -> Option<Expression> {
        let mut left = self.equality()?;
        while self.take_word("and") {
            left = Expression::Binary(Operator::And, Box::new(left), Box::new(self.equality()?));
        }
        Some(left)
    }

    fn equality(&mut self) -> Option<Expression> {
        let mut left = self.relational()?;
        loop {
            let operator = if self.take("!=") || self.take_word("ne") {
                Operator::NotEqual
            } else if self.take("=") || self.take_word("eq") {
                Operator::Equal
            } else {
                return Some(left);
            };
            left = Expression::Binary(operator, Box::new(left), Box::new(self.relational()?));
        }
    }

    fn relational(&mut self) -> Option<Expression> {
        let mut left = self.additive()?;
        loop {
            let operator = if self.take("<=") || self.take_word("le") {
                Operator::LessOrEqual
            } else if self.take(">=") || self.take_word("ge") {
                Operator::GreaterOrEqual
            } else if self.take("<") || self.take_word("lt") {
                Operator::Less
            } else if self.take(">") || self.take_word("gt") {
                Operator::Greater
            } else {
                return Some(left);
            };
            left = Expression::Binary(operator, Box::new(left), Box::new(self.additive()?));
        }
    }

    fn additive(&mut self) -> Option<Expression> {
        let mut left = self.multiplicative()?;
        loop {
            let operator = if self.take("+") {
                Operator::Add
            } else if self.take("-") {
                Operator::Subtract
            } else {
                return Some(left);
            };
            left = Expression::Binary(operator, Box::new(left), Box::new(self.multiplicative()?));
        }
    }

    fn multiplicative(&mut self) -> Option<Expression> {
        let mut left = self.unary()?;
        loop {
            let operator = if self.take("*") {
                Operator::Multiply
            } else if self.take_word("div") {
                Operator::Divide
            } else if self.take_word("mod") {
                Operator::Modulo
            } else {
                return Some(left);
            };
            left = Expression::Binary(operator, Box::new(left), Box::new(self.unary()?));
        }
    }

    fn unary(&mut self) -> Option<Expression> {
        let mut negative = false;
        let mut any = false;
        while self.take("-") {
            negative = !negative;
            any = true;
        }
        if !self.xpath && self.take_word("not") {
            return Some(Expression::Call("not".into(), vec![self.unary()?]));
        }
        let inner = self.union()?;
        if !any {
            return Some(inner);
        }
        let negated = Expression::Negate(Box::new(inner));
        Some(if negative {
            negated
        } else {
            Expression::Negate(Box::new(negated))
        })
    }

    fn union(&mut self) -> Option<Expression> {
        let mut left = self.path()?;
        while self.take("|") {
            left = Expression::Union(Box::new(left), Box::new(self.path()?));
        }
        Some(left)
    }

    fn path(&mut self) -> Option<Expression> {
        self.spaces();
        let primary = match self.peek()? {
            '(' => {
                self.at += 1;
                let inner = self.or()?;
                if !self.take(")") {
                    return None;
                }
                Some(inner)
            }
            quote @ ('"' | '\'') => {
                self.at += 1;
                let start = self.at;
                while self.peek()? != quote {
                    self.at += 1;
                }
                let text = self.chars[start..self.at].iter().collect();
                self.at += 1;
                Some(Expression::Literal(text))
            }
            c if c.is_ascii_digit()
                || (c == '.'
                    && self
                        .chars
                        .get(self.at + 1)
                        .is_some_and(char::is_ascii_digit)) =>
            {
                let start = self.at;
                while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '.') {
                    self.at += 1;
                }
                let text: String = self.chars[start..self.at].iter().collect();
                Some(Expression::Number(text.parse().ok()?))
            }
            _ => self.call()?,
        };
        let mut steps = Vec::new();
        let Some(primary) = primary else {
            let root = self.starts_with("/");
            if root && !self.starts_with("//") {
                self.at += 1;
                self.spaces();
                if !self.at_step() {
                    return Some(Expression::Path {
                        root,
                        start: None,
                        steps,
                    });
                }
                self.step(&mut steps)?;
            } else if !root {
                self.step(&mut steps)?;
            }
            self.steps(&mut steps)?;
            return Some(Expression::Path {
                root,
                start: None,
                steps,
            });
        };
        let predicates = self.predicates()?;
        let primary = if predicates.is_empty() {
            primary
        } else {
            Expression::Filter(Box::new(primary), predicates)
        };
        self.steps(&mut steps)?;
        Some(if steps.is_empty() {
            primary
        } else {
            Expression::Path {
                root: false,
                start: Some(Box::new(primary)),
                steps,
            }
        })
    }

    /// A function call, or `None` inside for what is not one.
    #[allow(clippy::option_option)]
    fn call(&mut self) -> Option<Option<Expression>> {
        let start = self.at;
        let Some(name) = self.name() else {
            return Some(None);
        };
        if matches!(
            name.as_str(),
            "text" | "node" | "comment" | "processing-instruction" | "pi"
        ) || !self.take("(")
        {
            self.at = start;
            return Some(None);
        }
        let known = if self.xpath {
            FUNCTIONS.contains(&name.as_str())
        } else {
            METHODS.contains(&name.as_str())
        };
        let unknown = "Unknown method.";
        if !known && !self.xpath {
            let end = self.token_end();
            self.error = Some(marked(&self.chars, unknown, start, end));
            return None;
        }
        let mut arguments = Vec::new();
        if !self.take(")") {
            loop {
                arguments.push(self.or()?);
                if self.take(")") {
                    break;
                }
                if !self.take(",") {
                    return None;
                }
            }
        }
        if !known {
            self.error = Some(marked(&self.chars, unknown, start, self.at));
            return None;
        }
        Some(Some(Expression::Call(name, arguments)))
    }

    /// A name with any prefix, leaving an axis' `::` alone.
    fn name(&mut self) -> Option<String> {
        self.spaces();
        let start = self.at;
        if !self.peek().is_some_and(|c| c != ':' && is_name_start(c)) {
            return None;
        }
        while let Some(c) = self.peek() {
            let next = self.chars.get(self.at + 1).copied();
            let colon = c == ':'
                && (next == Some(':')
                    || !next.is_some_and(is_name_start)
                    || self.chars[start..self.at].contains(&':'));
            if !is_name_char(c) || colon {
                break;
            }
            self.at += 1;
        }
        Some(self.chars[start..self.at].iter().collect())
    }

    fn at_step(&self) -> bool {
        self.peek()
            .is_some_and(|c| matches!(c, '.' | '@' | '*') || is_name_start(c))
    }

    /// The steps after a `/` or `//`.
    fn steps(&mut self, steps: &mut Vec<Step>) -> Option<()> {
        loop {
            if self.take("//") {
                steps.push(Step::plain(Axis::DescendantOrSelf, Test::Node));
            } else if !self.take("/") {
                return Some(());
            }
            self.step(steps)?;
        }
    }

    fn step(&mut self, steps: &mut Vec<Step>) -> Option<()> {
        self.spaces();
        if self.take("..") {
            let mut step = Step::plain(Axis::Parent, Test::Node);
            step.predicates = self.predicates()?;
            steps.push(step);
            return Some(());
        }
        if self.take(".") {
            let mut step = Step::plain(Axis::SelfNode, Test::Node);
            step.predicates = self.predicates()?;
            steps.push(step);
            return Some(());
        }
        let mut axis = Axis::Child;
        if self.take("@") {
            axis = Axis::Attribute;
        } else {
            let start = self.at;
            match self.name() {
                Some(name) if self.xpath && self.take("::") => {
                    axis = match name.as_str() {
                        "ancestor" => Axis::Ancestor,
                        "ancestor-or-self" => Axis::AncestorOrSelf,
                        "attribute" => Axis::Attribute,
                        "child" => Axis::Child,
                        "descendant" => Axis::Descendant,
                        "descendant-or-self" => Axis::DescendantOrSelf,
                        "following" => Axis::Following,
                        "following-sibling" => Axis::FollowingSibling,
                        "parent" => Axis::Parent,
                        "preceding" => Axis::Preceding,
                        "preceding-sibling" => Axis::PrecedingSibling,
                        "self" => Axis::SelfNode,
                        _ => return None,
                    };
                }
                _ => self.at = start,
            }
        }
        let test = self.test()?;
        // `//name` reaches every descendant of that name; only `[n]` needs to know which
        // parent each belongs to.
        let predicates = self.predicates()?;
        let mut step = Step {
            axis,
            test,
            predicates,
        };
        if axis == Axis::Child
            && step
                .predicates
                .iter()
                .all(|predicate| !positional(predicate))
            && steps.last().is_some_and(|last| {
                last.axis == Axis::DescendantOrSelf
                    && matches!(last.test, Test::Node)
                    && last.predicates.is_empty()
            })
        {
            steps.pop();
            step.axis = Axis::Descendant;
        }
        steps.push(step);
        Some(())
    }

    fn test(&mut self) -> Option<Test> {
        if self.take("*") {
            return Some(Test::Any);
        }
        let name = self.name()?;
        if self.take(":*") {
            self.prefixes.push(name.clone());
            return Some(Test::Prefix(name));
        }
        if !prefix(&name).is_empty() {
            self.prefixes.push(prefix(&name).to_owned());
        }
        let call = matches!(
            name.as_str(),
            "text" | "node" | "comment" | "processing-instruction" | "pi"
        );
        if !call || !self.take("(") {
            return Some(Test::Name(name));
        }
        let test = match name.as_str() {
            "text" => Test::Text,
            "node" => Test::Node,
            "comment" => Test::Comment,
            _ => match self.path_literal() {
                Some(target) => Test::Instruction(Some(target)),
                None => Test::Instruction(None),
            },
        };
        self.take(")").then_some(test)
    }

    fn path_literal(&mut self) -> Option<String> {
        self.spaces();
        let quote = self.peek().filter(|c| matches!(c, '"' | '\''))?;
        self.at += 1;
        let start = self.at;
        while self.peek()? != quote {
            self.at += 1;
        }
        let text = self.chars[start..self.at].iter().collect();
        self.at += 1;
        Some(text)
    }

    fn predicates(&mut self) -> Option<Vec<Expression>> {
        let mut predicates = Vec::new();
        while self.take("[") {
            self.spaces();
            if self.peek().is_none() {
                if !self.xpath {
                    return self.expected("]");
                }
                let end = self.chars.len();
                self.error = Some(marked(&self.chars, "Expression expected.", end, end));
                return None;
            }
            predicates.push(self.or()?);
            if !self.take("]") {
                return self.expected("]");
            }
        }
        Some(predicates)
    }
}

/// Whether a predicate may depend on the position: a number, or a call of position or last.
fn positional(expression: &Expression) -> bool {
    match expression {
        Expression::Binary(operator, left, right) => {
            matches!(
                operator,
                Operator::Add
                    | Operator::Subtract
                    | Operator::Multiply
                    | Operator::Divide
                    | Operator::Modulo
            ) || positional_inside(left)
                || positional_inside(right)
        }
        Expression::Number(_) | Expression::Negate(_) => true,
        Expression::Call(name, arguments) => {
            !matches!(
                name.as_str(),
                "not" | "contains" | "starts-with" | "boolean" | "true" | "false"
            ) || arguments.iter().any(positional_inside)
        }
        _ => false,
    }
}

/// Whether an operand or argument may depend on the position.
fn positional_inside(expression: &Expression) -> bool {
    match expression {
        Expression::Number(_) => false,
        Expression::Negate(inner) => positional_inside(inner),
        Expression::Binary(_, left, right) => positional_inside(left) || positional_inside(right),
        Expression::Call(name, arguments) => {
            matches!(name.as_str(), "position" | "last" | "index" | "end")
                || arguments.iter().any(positional_inside)
        }
        _ => false,
    }
}

enum Value {
    Nodes(Vec<usize>),
    Text(String),
    Number(f64),
    Bool(bool),
}

/// The node a predicate looks at, and its place among the others, from 1.
#[derive(Clone, Copy)]
struct Focus {
    node: usize,
    position: usize,
    size: usize,
}

fn number(text: &str) -> f64 {
    let text = text.trim_matches(super::dom::is_space);
    let plain = text
        .strip_prefix('-')
        .unwrap_or(text)
        .chars()
        .all(|c| c.is_ascii_digit() || c == '.');
    if plain {
        text.parse().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

impl Source<'_> {
    fn string(&self, value: &Value) -> String {
        match value {
            Value::Nodes(nodes) => self
                .ordered(nodes.clone())
                .first()
                .map_or_else(String::new, |&node| string_value(self.nodes, node)),
            Value::Text(text) => text.clone(),
            Value::Number(number) if number.is_infinite() => if *number > 0.0 {
                "Infinity"
            } else {
                "-Infinity"
            }
            .into(),
            Value::Number(number) if *number == 0.0 => "0".into(),
            Value::Number(number) => number.to_string(),
            Value::Bool(flag) => flag.to_string(),
        }
    }

    fn number(&self, value: &Value) -> f64 {
        match value {
            Value::Number(number) => *number,
            Value::Bool(flag) => f64::from(u8::from(*flag)),
            other => number(&self.string(other)),
        }
    }

    fn boolean(value: &Value) -> bool {
        match value {
            Value::Nodes(nodes) => !nodes.is_empty(),
            Value::Text(text) => !text.is_empty(),
            Value::Number(number) => *number != 0.0 && !number.is_nan(),
            Value::Bool(flag) => *flag,
        }
    }

    /// `nodes` once each, in document order.
    fn ordered(&self, mut nodes: Vec<usize>) -> Vec<usize> {
        let Some(&first) = nodes.first() else {
            return nodes;
        };
        if nodes.len() == 1 {
            return nodes;
        }
        let mut root = first;
        while let Some(parent) = self.nodes[root].parent {
            root = parent;
        }
        let mut order = HashMap::new();
        for id in std::iter::once(root).chain(descendants(self.nodes, root)) {
            order.insert(id, order.len());
            for &attribute in &self.nodes[id].attributes {
                order.insert(attribute, order.len());
                for &child in &self.nodes[attribute].children {
                    order.insert(child, order.len());
                }
            }
        }
        nodes.sort_by_key(|id| order.get(id).copied().unwrap_or(usize::MAX));
        nodes.dedup();
        nodes
    }

    fn evaluate(&self, expression: &Expression, focus: Focus) -> Option<Value> {
        Some(match expression {
            Expression::Literal(text) => Value::Text(text.clone()),
            Expression::Number(number) => Value::Number(*number),
            Expression::Negate(inner) => Value::Number(-self.number(&self.evaluate(inner, focus)?)),
            Expression::Binary(operator, left, right) => {
                self.binary(*operator, left, right, focus)?
            }
            Expression::Union(left, right) => {
                let (Value::Nodes(mut left), Value::Nodes(right)) =
                    (self.evaluate(left, focus)?, self.evaluate(right, focus)?)
                else {
                    return None;
                };
                left.extend(right);
                Value::Nodes(self.ordered(left))
            }
            Expression::Filter(inner, predicates) => {
                let Value::Nodes(nodes) = self.evaluate(inner, focus)? else {
                    return None;
                };
                Value::Nodes(self.filter(self.ordered(nodes), predicates)?)
            }
            Expression::Path { root, start, steps } => {
                let start = match start {
                    Some(start) => match self.evaluate(start, focus)? {
                        Value::Nodes(nodes) => self.ordered(nodes),
                        _ => return None,
                    },
                    None if *root => {
                        let mut top = focus.node;
                        while let Some(parent) = self.nodes[top].parent {
                            top = parent;
                        }
                        vec![top]
                    }
                    None => vec![focus.node],
                };
                Value::Nodes(self.path(start, steps)?)
            }
            Expression::Call(name, arguments) => self.call(name, arguments, focus)?,
        })
    }

    fn path(&self, start: Vec<usize>, steps: &[Step]) -> Option<Vec<usize>> {
        let mut current = start;
        // Whether one node may be inside another, so that their results interleave.
        let mut nested = current.len() > 1;
        for step in steps {
            let mut next = Vec::new();
            for &node in &current {
                let found = self.axis(node, step)?;
                next.extend(self.filter(found, &step.predicates)?);
            }
            let simple = matches!(step.axis, Axis::Child | Axis::Attribute | Axis::SelfNode);
            if !simple || nested && current.len() > 1 {
                next = self.ordered(next);
            }
            nested |= !simple;
            current = next;
        }
        Some(current)
    }

    /// `nodes`, in the order of their axis, that meet each predicate.
    fn filter(&self, mut nodes: Vec<usize>, predicates: &[Expression]) -> Option<Vec<usize>> {
        for predicate in predicates {
            let size = nodes.len();
            let mut kept = Vec::new();
            for (index, node) in nodes.into_iter().enumerate() {
                let focus = Focus {
                    node,
                    position: index + 1,
                    size,
                };
                let holds = match self.evaluate(predicate, focus)? {
                    Value::Number(number) if self.xpath => number == focus.position as f64,
                    // XSLPattern counts from 0, and from the end backwards from -1.
                    Value::Number(number) if number < 0.0 => number + size as f64 == index as f64,
                    Value::Number(number) => number == index as f64,
                    value => Self::boolean(&value),
                };
                if holds {
                    kept.push(node);
                }
            }
            nodes = kept;
        }
        Some(nodes)
    }

    /// The nodes of a step's axis that meet its test, nearest first.
    fn axis(&self, node: usize, step: &Step) -> Option<Vec<usize>> {
        let nodes = self.nodes;
        let entry = &nodes[node];
        let is_attribute = entry.kind == Kind::Attribute;
        let ancestors = || std::iter::successors(entry.parent, |&id| nodes[id].parent);
        let siblings = || -> (&[usize], usize) {
            let parent = entry.parent.filter(|_| !is_attribute);
            let all = parent.map_or(&[][..], |parent| nodes[parent].children.as_slice());
            let at = all.iter().position(|&id| id == node).unwrap_or(0);
            (all, at)
        };
        let found: Vec<usize> = match step.axis {
            Axis::Child if is_attribute => Vec::new(),
            Axis::Child => entry.children.clone(),
            Axis::Descendant if is_attribute => Vec::new(),
            Axis::Descendant => descendants(nodes, node),
            Axis::DescendantOrSelf => {
                let mut all = vec![node];
                if !is_attribute {
                    all.extend(descendants(nodes, node));
                }
                all
            }
            Axis::SelfNode => vec![node],
            Axis::Parent => entry.parent.into_iter().collect(),
            Axis::Ancestor => ancestors().collect(),
            Axis::AncestorOrSelf => std::iter::once(node).chain(ancestors()).collect(),
            Axis::Attribute => entry
                .attributes
                .iter()
                .copied()
                .filter(|&id| entry.kind == Kind::Element && !nodes[id].is_declaration())
                .collect(),
            Axis::FollowingSibling => {
                let (all, at) = siblings();
                all.iter().skip(at + 1).copied().collect()
            }
            Axis::PrecedingSibling => {
                let (all, at) = siblings();
                all[..at].iter().rev().copied().collect()
            }
            Axis::Following | Axis::Preceding => {
                let after = step.axis == Axis::Following;
                let mut found = Vec::new();
                for id in std::iter::once(node).chain(ancestors()) {
                    let Some(parent) = nodes[id].parent else {
                        break;
                    };
                    let all = &nodes[parent].children;
                    let at = all.iter().position(|&child| child == id);
                    let Some(at) = at else {
                        // From an attribute, what follows its element's start tag.
                        if after {
                            found.extend(descendants(nodes, parent));
                        }
                        continue;
                    };
                    if after {
                        for &child in &all[at + 1..] {
                            found.push(child);
                            found.extend(descendants(nodes, child));
                        }
                    } else {
                        for &child in all[..at].iter().rev() {
                            let mut inner = descendants(nodes, child);
                            inner.reverse();
                            found.extend(inner);
                            found.push(child);
                        }
                    }
                }
                found
            }
        };
        let mut kept = Vec::new();
        for id in found {
            if self.meets(id, &step.test, step.axis == Axis::Attribute)? {
                kept.push(id);
            }
        }
        Some(kept)
    }

    fn meets(&self, id: usize, test: &Test, attribute: bool) -> Option<bool> {
        let node = &self.nodes[id];
        let principal = if attribute {
            Kind::Attribute
        } else {
            Kind::Element
        };
        Some(match test {
            Test::Node => node.kind != Kind::DocumentType,
            Test::Text => node.is_text(),
            Test::Comment => node.kind == Kind::Comment,
            Test::Instruction(target) => {
                node.kind == Kind::Instruction
                    && target.as_ref().is_none_or(|target| *target == node.name)
            }
            Test::Any => node.kind == principal,
            Test::Prefix(used) => {
                let space = self.namespace(used)?;
                node.kind == principal
                    && space.map_or(prefix(&node.name) == used, |space| node.namespace == space)
            }
            Test::Name(name) => {
                if node.kind != principal {
                    // An undeclared prefix is an error whatever the node is.
                    if !prefix(name).is_empty() {
                        self.namespace(prefix(name))?;
                    }
                    return Some(false);
                }
                let used = prefix(name);
                if used.is_empty() {
                    // XSLPattern compares the names as they are written (Excel, c6b).
                    node.name == *name && (!self.xpath || node.namespace.is_empty())
                } else {
                    match self.namespace(used)? {
                        Some(space) => {
                            local_name(&node.name) == local_name(name) && node.namespace == space
                        }
                        None => node.name == *name,
                    }
                }
            }
        })
    }

    /// The namespace of a prefix in a query. XPath knows those of `SelectionNamespaces` alone;
    /// in XSLPattern another prefix is compared as it is written.
    #[allow(clippy::option_option)]
    fn namespace(&self, used: &str) -> Option<Option<&str>> {
        let found = self.namespaces.iter().find(|(name, _)| name == used);
        match found {
            Some((_, uri)) => Some(Some(uri)),
            None if used == "xml" => Some(Some("http://www.w3.org/XML/1998/namespace")),
            None if self.xpath => None,
            None => Some(None),
        }
    }

    fn binary(
        &self,
        operator: Operator,
        left: &Expression,
        right: &Expression,
        focus: Focus,
    ) -> Option<Value> {
        let left = self.evaluate(left, focus)?;
        if operator == Operator::Or && Self::boolean(&left) {
            return Some(Value::Bool(true));
        }
        if operator == Operator::And && !Self::boolean(&left) {
            return Some(Value::Bool(false));
        }
        let right = self.evaluate(right, focus)?;
        let arithmetic = |apply: fn(f64, f64) -> f64| {
            Value::Number(apply(self.number(&left), self.number(&right)))
        };
        Some(match operator {
            Operator::Or | Operator::And => Value::Bool(Self::boolean(&right)),
            Operator::Add => arithmetic(|a, b| a + b),
            Operator::Subtract => arithmetic(|a, b| a - b),
            Operator::Multiply => arithmetic(|a, b| a * b),
            Operator::Divide => arithmetic(|a, b| a / b),
            Operator::Modulo => arithmetic(|a, b| a % b),
            _ => Value::Bool(self.compare(operator, &left, &right)),
        })
    }

    fn compare(&self, operator: Operator, left: &Value, right: &Value) -> bool {
        // A node set holds when some node of it does; in XSLPattern its first node decides.
        let each = |value: &Value| -> Option<Vec<Value>> {
            let Value::Nodes(nodes) = value else {
                return None;
            };
            let nodes = self.ordered(nodes.clone());
            let count = if self.xpath { nodes.len() } else { 1 };
            let texts = nodes.into_iter().take(count);
            Some(
                texts
                    .map(|node| Value::Text(string_value(self.nodes, node)))
                    .collect(),
            )
        };
        match (left, right) {
            (Value::Bool(_), Value::Nodes(nodes)) | (Value::Nodes(nodes), Value::Bool(_)) => {
                let set = Value::Bool(!nodes.is_empty());
                if matches!(left, Value::Bool(_)) {
                    self.compare(operator, left, &set)
                } else {
                    self.compare(operator, &set, right)
                }
            }
            (Value::Nodes(_), _) => each(left)
                .unwrap_or_default()
                .iter()
                .any(|item| self.compare(operator, item, right)),
            (_, Value::Nodes(_)) => each(right)
                .unwrap_or_default()
                .iter()
                .any(|item| self.compare(operator, left, item)),
            _ if matches!(operator, Operator::Equal | Operator::NotEqual) => {
                let equal = if matches!(left, Value::Bool(_)) || matches!(right, Value::Bool(_)) {
                    Self::boolean(left) == Self::boolean(right)
                } else if matches!(left, Value::Number(_)) || matches!(right, Value::Number(_)) {
                    self.number(left) == self.number(right)
                } else {
                    self.string(left) == self.string(right)
                };
                equal == (operator == Operator::Equal)
            }
            _ => {
                let (left, right) = (self.number(left), self.number(right));
                match operator {
                    Operator::Less => left < right,
                    Operator::LessOrEqual => left <= right,
                    Operator::Greater => left > right,
                    _ => left >= right,
                }
            }
        }
    }

    fn call(&self, name: &str, arguments: &[Expression], focus: Focus) -> Option<Value> {
        // XSLPattern's own methods; XPath's are not its.
        if !self.xpath {
            return Some(match (name, arguments) {
                ("index", []) => Value::Number((focus.position - 1) as f64),
                ("end", []) => Value::Bool(focus.position == focus.size),
                ("not", [inner]) => Value::Bool(!Self::boolean(&self.evaluate(inner, focus)?)),
                _ => return None,
            });
        }
        let values: Vec<Value> = arguments
            .iter()
            .map(|argument| self.evaluate(argument, focus))
            .collect::<Option<_>>()?;
        let this = || Value::Nodes(vec![focus.node]);
        let text = |index: usize| -> String {
            values
                .get(index)
                .map_or_else(|| self.string(&this()), |value| self.string(value))
        };
        let first = || -> Option<Option<usize>> {
            match values.first() {
                None => Some(Some(focus.node)),
                Some(Value::Nodes(nodes)) => Some(self.ordered(nodes.clone()).first().copied()),
                Some(_) => None,
            }
        };
        let names = |id: usize| -> bool {
            matches!(
                self.nodes[id].kind,
                Kind::Element | Kind::Attribute | Kind::Instruction
            )
        };
        Some(match (name, values.len()) {
            ("position", 0) => Value::Number(focus.position as f64),
            ("last", 0) => Value::Number(focus.size as f64),
            ("count", 1) => match &values[0] {
                Value::Nodes(nodes) => Value::Number(self.ordered(nodes.clone()).len() as f64),
                _ => return None,
            },
            ("sum", 1) => match &values[0] {
                Value::Nodes(nodes) => Value::Number(
                    self.ordered(nodes.clone())
                        .into_iter()
                        .map(|node| number(&string_value(self.nodes, node)))
                        .sum(),
                ),
                _ => return None,
            },
            ("name", 0 | 1) => Value::Text(
                first()?
                    .filter(|&id| names(id))
                    .map_or_else(String::new, |id| self.nodes[id].name.clone()),
            ),
            ("local-name", 0 | 1) => Value::Text(
                first()?
                    .filter(|&id| names(id))
                    .map_or_else(String::new, |id| {
                        local_name(&self.nodes[id].name).to_owned()
                    }),
            ),
            ("namespace-uri", 0 | 1) => Value::Text(
                first()?.map_or_else(String::new, |id| self.nodes[id].namespace.clone()),
            ),
            ("string", 0 | 1) => Value::Text(text(0)),
            ("number", 0 | 1) => {
                Value::Number(self.number(values.first().unwrap_or(&Value::Text(text(0)))))
            }
            ("boolean", 1) => Value::Bool(Self::boolean(&values[0])),
            ("not", 1) => Value::Bool(!Self::boolean(&values[0])),
            ("true", 0) => Value::Bool(true),
            ("false", 0) => Value::Bool(false),
            ("floor", 1) => Value::Number(self.number(&values[0]).floor()),
            ("ceiling", 1) => Value::Number(self.number(&values[0]).ceil()),
            ("round", 1) => Value::Number((self.number(&values[0]) + 0.5).floor()),
            ("concat", 2..) => Value::Text(values.iter().map(|value| self.string(value)).collect()),
            ("starts-with", 2) => Value::Bool(text(0).starts_with(&text(1))),
            ("contains", 2) => Value::Bool(text(0).contains(&text(1))),
            ("substring-before", 2) => Value::Text(
                text(0)
                    .split_once(&text(1))
                    .map_or_else(String::new, |(before, _)| before.to_owned()),
            ),
            ("substring-after", 2) => Value::Text(
                text(0)
                    .split_once(&text(1))
                    .map_or_else(String::new, |(_, after)| after.to_owned()),
            ),
            ("substring", 2 | 3) => {
                let round = |value: &Value| (self.number(value) + 0.5).floor();
                let from = round(&values[1]);
                let to = values
                    .get(2)
                    .map_or(f64::INFINITY, |length| from + round(length));
                Value::Text(
                    text(0)
                        .chars()
                        .enumerate()
                        .filter(|&(index, _)| {
                            let position = (index + 1) as f64;
                            position >= from && position < to
                        })
                        .map(|(_, c)| c)
                        .collect(),
                )
            }
            ("string-length", 0 | 1) => Value::Number(text(0).encode_utf16().count() as f64),
            ("normalize-space", 0 | 1) => Value::Text(
                text(0)
                    .split(super::dom::is_space)
                    .filter(|word| !word.is_empty())
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            ("translate", 3) => {
                let (from, to): (Vec<char>, Vec<char>) =
                    (text(1).chars().collect(), text(2).chars().collect());
                Value::Text(
                    text(0)
                        .chars()
                        .filter_map(|c| match from.iter().position(|&old| old == c) {
                            Some(at) => to.get(at).copied(),
                            None => Some(c),
                        })
                        .collect(),
                )
            }
            _ => return None,
        })
    }
}
