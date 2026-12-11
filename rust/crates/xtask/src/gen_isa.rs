//! `cargo xtask gen-isa` generates the checked-in ISA tables under
//! `lg1xx-isa/src/generated/` from `truth/isa/instbits.tsv` and
//! `truth/isa/opcode_formulas.tsv`, and checks that the checked-in tables match a
//! fresh regeneration. The digest is hand-written so the generator needs no crypto
//! dependency and the trust anchor in the generated header stays self-contained.

use std::error::Error;
use std::fmt::Write;
use std::fs;

use crate::Paths;

/// The source of the opcode and `InstBits` tables, relative to the repo root.
const INSTBITS_TSV: &str = "truth/isa/instbits.tsv";

/// The source of the `encode_vi` formulas, relative to the repo root.
const FORMULAS_TSV: &str = "truth/isa/opcode_formulas.tsv";

/// The generated module, relative to the rust workspace.
const GENERATED_MODULE: &str = "crates/lg1xx-isa/src/generated/mod.rs";

/// The number of opcodes in `instbits.tsv`, which sets the enum and array size.
const OPCODE_COUNT: usize = 3669;

/// The instruction operand slots the VI encoding uses, `op0..op12`. Mirrors
/// `OPERAND_SLOTS` in `lg1xx-isa`, which owns the value for the public `encode_vi`
/// signature. The generator bounds `operand_index` below this, so a formula naming a
/// larger slot fails generation instead of indexing out of range.
const OPERAND_SLOTS: usize = 13;

/// One `instbits.tsv` row: the opcode number, its `InstBits` and its name.
#[derive(Debug)]
struct Opcode {
    number: u16,
    instbits: u64,
    name: String,
}

/// One bitfield move of an `encode_vi` formula. The field order matches the generated
/// `ViMove` tuple struct in `lg1xx-isa`: `(src, src_start, width, dst)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Move {
    src: u8,
    src_start: u8,
    width: u8,
    dst: u8,
}

/// One `opcode_formulas.tsv` row after decomposition, indexed by opcode number.
#[derive(Debug)]
enum FormulaRow {
    /// The closed compiler left this opcode as `UNK`, so there is no closed-form encoding.
    Unimplemented,
    /// The formula reduced to bitfield moves over the `InstBits` base.
    Moves(Vec<Move>),
}

/// Generates the tables, or with `check` compares a fresh regeneration against the
/// checked-in file and fails on any difference.
pub(crate) fn run(paths: &Paths, check: bool) -> Result<(), Box<dyn Error>> {
    let instbits_raw = fs::read(paths.repo.join(INSTBITS_TSV))?;
    let formulas_raw = fs::read(paths.repo.join(FORMULAS_TSV))?;
    let opcodes = parse(&instbits_raw)?;
    let rows = parse_formula_rows(&formulas_raw, &opcodes)?;
    let generated_path = paths.workspace.join(GENERATED_MODULE);
    let content = generate(&opcodes, &instbits_raw, &rows, &formulas_raw);

    if check {
        let on_disk = fs::read_to_string(&generated_path)
            .map_err(|err| format!("cannot read {GENERATED_MODULE}: {err}"))?;
        if on_disk != content {
            return Err(format!(
                "{GENERATED_MODULE} is stale, run `cargo xtask gen-isa` after editing the truth/isa tables"
            )
            .into());
        }
        eprintln!("gen-isa: {GENERATED_MODULE} matches {INSTBITS_TSV} and {FORMULAS_TSV}");
        Ok(())
    } else {
        if let Some(parent) = generated_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&generated_path, content)?;
        eprintln!("gen-isa: wrote {}", generated_path.display());
        Ok(())
    }
}

/// The ci entry point: regenerate and compare, failing on a stale file.
pub(crate) fn check(paths: &Paths) -> Result<(), Box<dyn Error>> {
    run(paths, true)
}

/// The full content of `generated/mod.rs`: the opcode enum, the `InstBits` table and
/// the `encode_vi` move table, from the parsed sources and their digests.
fn generate(
    opcodes: &[Opcode],
    instbits_raw: &[u8],
    rows: &[FormulaRow],
    formulas_raw: &[u8],
) -> String {
    let sha_instbits = sha256_hex(instbits_raw);
    let sha_formulas = sha256_hex(formulas_raw);
    let count = opcodes.len();

    let mut lines: Vec<String> = Vec::with_capacity(count * 2 + 32);
    lines.push("//! Generated ISA tables. `cargo xtask gen-isa` writes this file".to_owned());
    lines.push("//! from `truth/isa/instbits.tsv` and `truth/isa/opcode_formulas.tsv`.".to_owned());
    lines.push("//! Do not edit it by hand.".to_owned());
    lines.push("//!".to_owned());
    lines.push(format!("//! Source `instbits.tsv` sha256: {sha_instbits}"));
    lines.push(format!(
        "//! Source `opcode_formulas.tsv` sha256: {sha_formulas}"
    ));
    lines.push(String::new());
    lines.push("use crate::ViMove;".to_owned());
    lines.push(String::new());
    lines.push(format!(
        "/// The {count} opcodes the closed compiler records, sorted by opcode number."
    ));
    lines.push(
        "#[expect(non_camel_case_types, reason = \"variant names mirror truth/isa/instbits.tsv\")]"
            .to_owned(),
    );
    lines.push("#[derive(Debug, Clone, Copy, PartialEq, Eq)]".to_owned());
    lines.push("#[repr(u16)]".to_owned());
    lines.push("#[rustfmt::skip]".to_owned());
    lines.push("pub enum McOpcode {".to_owned());
    lines.extend(
        opcodes
            .iter()
            .map(|opcode| format!("    {} = {},", opcode.name, opcode.number)),
    );
    lines.push("}".to_owned());
    lines.push(String::new());
    lines
        .push("/// The 64-bit `InstBits` of each `McOpcode`, indexed by opcode number.".to_owned());
    lines.push("#[rustfmt::skip]".to_owned());
    lines.push(format!("pub static INSTBITS: [u64; {count}] = ["));
    lines.extend(
        opcodes
            .iter()
            .map(|opcode| format!("    {},", hex_grouped(opcode.instbits))),
    );
    lines.push("];".to_owned());
    lines.push(String::new());
    lines.push(
        "/// The `encode_vi` bitfield moves of each `McOpcode`, indexed by opcode number."
            .to_owned(),
    );
    lines.push(
        "/// `None` marks an opcode the closed compiler left as `UNK`, which has no".to_owned(),
    );
    lines.push("/// closed-form encoding.".to_owned());
    lines.push("#[rustfmt::skip]".to_owned());
    lines.push(format!(
        "pub static VI_MOVES: &[Option<&[ViMove]>; {count}] = &["
    ));
    lines.extend(rows.iter().map(|row| match row {
        FormulaRow::Unimplemented => "    None,".to_owned(),
        FormulaRow::Moves(moves) => {
            let rendered: Vec<String> = moves
                .iter()
                .map(|mv| {
                    format!(
                        "ViMove({}, {}, {}, {})",
                        mv.src, mv.src_start, mv.width, mv.dst
                    )
                })
                .collect();
            format!("    Some(&[{}]),", rendered.join(", "))
        }
    }));
    lines.push("];".to_owned());

    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Reads `instbits.tsv` into opcodes sorted by number, rejecting a non-contiguous
/// `0..count` range or a name that is not a plain Rust identifier.
fn parse(tsv: &[u8]) -> Result<Vec<Opcode>, Box<dyn Error>> {
    let text = std::str::from_utf8(tsv)?;
    let mut opcodes = Vec::with_capacity(OPCODE_COUNT);

    for (line_no, line) in text.lines().enumerate() {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split('\t');
        let number = fields
            .next()
            .and_then(|value| value.parse::<u16>().ok())
            .ok_or_else(|| format!("line {}: bad opcode number", line_no + 1))?;
        let instbits_text = fields
            .next()
            .ok_or_else(|| format!("line {}: missing InstBits", line_no + 1))?;
        let instbits = u64::from_str_radix(
            instbits_text.strip_prefix("0x").unwrap_or(instbits_text),
            16,
        )
        .map_err(|err| {
            format!(
                "line {}: bad InstBits {instbits_text:?}: {err}",
                line_no + 1
            )
        })?;
        let name = fields
            .next()
            .ok_or_else(|| format!("line {}: missing name", line_no + 1))?;
        if fields.next().is_some() {
            return Err(format!("line {}: unexpected extra field", line_no + 1).into());
        }
        if !is_plain_ident(name) {
            return Err(format!(
                "line {}: name {name:?} is not a plain Rust identifier",
                line_no + 1
            )
            .into());
        }
        opcodes.push(Opcode {
            number,
            instbits,
            name: name.to_owned(),
        });
    }

    opcodes.sort_by_key(|opcode| opcode.number);
    if opcodes.len() != OPCODE_COUNT {
        return Err(format!("expected {OPCODE_COUNT} opcodes, found {}", opcodes.len()).into());
    }
    for (index, opcode) in opcodes.iter().enumerate() {
        if usize::from(opcode.number) != index {
            return Err(format!(
                "opcode numbers are not contiguous 0..{OPCODE_COUNT}, {} at index {index}",
                opcode.number
            )
            .into());
        }
    }
    Ok(opcodes)
}

/// Reads `opcode_formulas.tsv`, checks the row count, contiguity and the B2 `InstBits=`
/// agreement with `instbits.tsv`, and decomposes every closed-form row into bitfield
/// moves. Rows are returned indexed by opcode number.
fn parse_formula_rows(
    formulas_raw: &[u8],
    opcodes: &[Opcode],
) -> Result<Vec<FormulaRow>, Box<dyn Error>> {
    let text = std::str::from_utf8(formulas_raw)?;
    let mut parsed: Vec<(u16, FormulaRow)> = Vec::with_capacity(OPCODE_COUNT);

    for (line_no, line) in text.lines().enumerate() {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() != 5 {
            return Err(format!(
                "line {}: expected 5 fields, found {}",
                line_no + 1,
                fields.len()
            )
            .into());
        }
        let number = fields[0]
            .parse::<u16>()
            .map_err(|_| format!("line {}: bad opcode number {:?}", line_no + 1, fields[0]))?;
        // Field 1 is the name and field 2 the body address, and `encode_vi` needs neither.
        let instbits_token = fields[3];
        let formula = fields[4];
        let opcode = opcodes.get(usize::from(number)).ok_or_else(|| {
            format!(
                "line {}: opcode number {number} is out of range",
                line_no + 1
            )
        })?;
        let token_hex = instbits_token
            .strip_prefix("InstBits=")
            .and_then(|value| {
                u64::from_str_radix(value.strip_prefix("0x").unwrap_or(value), 16).ok()
            })
            .ok_or_else(|| {
                format!(
                    "line {}: missing or bad InstBits= token {:?}",
                    line_no + 1,
                    instbits_token
                )
            })?;
        if token_hex != opcode.instbits {
            return Err(format!(
                "line {}: InstBits {token_hex:#x} does not match instbits.tsv {:#x}",
                line_no + 1,
                opcode.instbits
            )
            .into());
        }
        parsed.push((
            number,
            classify_formula(formula, opcode.instbits, u64::from(number))?,
        ));
    }

    parsed.sort_by_key(|(number, _)| *number);
    if parsed.len() != OPCODE_COUNT {
        return Err(format!(
            "expected {OPCODE_COUNT} formula rows, found {}",
            parsed.len()
        )
        .into());
    }
    let mut rows = Vec::with_capacity(OPCODE_COUNT);
    for (index, (number, row)) in parsed.into_iter().enumerate() {
        if usize::from(number) != index {
            return Err(format!(
                "formula numbers are not contiguous 0..{OPCODE_COUNT}, {number} at index {index}"
            )
            .into());
        }
        rows.push(row);
    }
    Ok(rows)
}

/// Parses one formula and classifies it: `Unk` anywhere means the closed compiler left
/// an operand unresolved, so the row is unimplemented, otherwise it decomposes into moves
/// and the moves are checked to reproduce the formula. `seed` makes the check deterministic.
fn classify_formula(formula: &str, instbits: u64, seed: u64) -> Result<FormulaRow, Box<dyn Error>> {
    let expr = parse_formula(formula)?;
    if contains_unk(&expr) {
        return Ok(FormulaRow::Unimplemented);
    }
    let moves = decompose(&expr, instbits, formula)?;
    verify_moves(&expr, &moves, instbits, formula, seed)?;
    Ok(FormulaRow::Moves(moves))
}

/// One lexical token of a formula. `'shr'` and `'op'` are the quoted atoms of the
/// right-shift tuple dump `('shr', ('op', N), R)` that `gen-body_formula.py` emits for
/// right shifts its `fmt` has no case for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Ident(String),
    Num(u64),
    Str(String),
    Pipe,
    Amp,
    Shl,
    LParen,
    RParen,
    Comma,
}

/// One parsed formula. `Shr` is the right-shift tuple atom, `Unk` an unresolved operand.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Expr {
    Operand(u8),
    InstBits,
    Const(u64),
    Unk,
    Shr { op: u8, amount: u32 },
    And(Box<Expr>, Box<Expr>),
    Shl(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
}

/// Splits a formula into tokens. Numbers are `0x` hex or decimal. The only operators are
/// `|`, `&` and `<<`. `fmt` parenthesizes every operation, so precedence never decides.
fn tokenize(formula: &str) -> Result<Vec<Token>, Box<dyn Error>> {
    let bytes = formula.as_bytes();
    let mut tokens: Vec<Token> = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b' ' | b'\t' => index += 1,
            b'(' => {
                tokens.push(Token::LParen);
                index += 1;
            }
            b')' => {
                tokens.push(Token::RParen);
                index += 1;
            }
            b',' => {
                tokens.push(Token::Comma);
                index += 1;
            }
            b'|' => {
                tokens.push(Token::Pipe);
                index += 1;
            }
            b'&' => {
                tokens.push(Token::Amp);
                index += 1;
            }
            b'<' if bytes.get(index + 1) == Some(&b'<') => {
                tokens.push(Token::Shl);
                index += 2;
            }
            b'\'' => {
                let start = index + 1;
                let end = bytes[start..]
                    .iter()
                    .position(|&ch| ch == b'\'')
                    .map(|offset| start + offset)
                    .ok_or_else(|| format!("unterminated string in formula {formula:?}"))?;
                tokens.push(Token::Str(
                    std::str::from_utf8(&bytes[start..end])?.to_owned(),
                ));
                index = end + 1;
            }
            b'0' if bytes.get(index + 1) == Some(&b'x') => {
                let mut value: u64 = 0;
                let mut digits = 0;
                index += 2;
                while index < bytes.len() && bytes[index].is_ascii_hexdigit() {
                    let digit = hex_digit(bytes[index])?;
                    value = value
                        .checked_mul(16)
                        .and_then(|v| v.checked_add(digit))
                        .ok_or_else(|| {
                            format!("hex literal in formula {formula:?} overflows u64")
                        })?;
                    digits += 1;
                    index += 1;
                }
                if digits == 0 {
                    return Err(format!("empty hex literal in formula {formula:?}").into());
                }
                tokens.push(Token::Num(value));
            }
            byte if byte.is_ascii_digit() => {
                let mut value: u64 = 0;
                while index < bytes.len() && bytes[index].is_ascii_digit() {
                    let digit = u64::from(bytes[index] - b'0');
                    value = value
                        .checked_mul(10)
                        .and_then(|v| v.checked_add(digit))
                        .ok_or_else(|| {
                            format!("decimal literal in formula {formula:?} overflows u64")
                        })?;
                    index += 1;
                }
                tokens.push(Token::Num(value));
            }
            byte if byte.is_ascii_alphabetic() || byte == b'_' => {
                let start = index;
                while index < bytes.len()
                    && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
                {
                    index += 1;
                }
                tokens.push(Token::Ident(
                    std::str::from_utf8(&bytes[start..index])?.to_owned(),
                ));
            }
            other => {
                return Err(format!("unexpected byte {other:#04x} in formula {formula:?}").into());
            }
        }
    }
    Ok(tokens)
}

fn hex_digit(byte: u8) -> Result<u64, Box<dyn Error>> {
    match byte {
        b'0'..=b'9' => Ok(u64::from(byte - b'0')),
        b'a'..=b'f' => Ok(u64::from(byte - b'a') + 10),
        b'A'..=b'F' => Ok(u64::from(byte - b'A') + 10),
        _ => Err(format!("not a hex digit: {byte:#04x}").into()),
    }
}

/// A cursor over the token stream. `parse_formula` is the entry point.
struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    formula: &'a str,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn bump(&mut self) -> Result<Token, Box<dyn Error>> {
        let token = self
            .tokens
            .get(self.pos)
            .cloned()
            .ok_or_else(|| format!("unexpected end of formula {:?}", self.formula))?;
        self.pos += 1;
        Ok(token)
    }

    fn expect(&mut self, expected: &Token) -> Result<(), Box<dyn Error>> {
        let found = self.bump()?;
        if &found != expected {
            return Err(format!(
                "expected {expected:?} in formula {:?}, found {found:?}",
                self.formula
            )
            .into());
        }
        Ok(())
    }

    fn expect_num(&mut self) -> Result<u64, Box<dyn Error>> {
        match self.bump()? {
            Token::Num(value) => Ok(value),
            found => Err(format!(
                "expected a number in formula {:?}, found {found:?}",
                self.formula
            )
            .into()),
        }
    }

    fn parse_or(&mut self) -> Result<Expr, Box<dyn Error>> {
        let mut left = self.parse_and()?;
        while self.peek() == Some(&Token::Pipe) {
            self.pos += 1;
            left = Expr::Or(Box::new(left), Box::new(self.parse_and()?));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr, Box<dyn Error>> {
        let mut left = self.parse_shift()?;
        while self.peek() == Some(&Token::Amp) {
            self.pos += 1;
            left = Expr::And(Box::new(left), Box::new(self.parse_shift()?));
        }
        Ok(left)
    }

    fn parse_shift(&mut self) -> Result<Expr, Box<dyn Error>> {
        let mut left = self.parse_atom()?;
        while self.peek() == Some(&Token::Shl) {
            self.pos += 1;
            left = Expr::Shl(Box::new(left), Box::new(self.parse_atom()?));
        }
        Ok(left)
    }

    fn parse_atom(&mut self) -> Result<Expr, Box<dyn Error>> {
        match self.bump()? {
            Token::Num(value) => Ok(Expr::Const(value)),
            Token::Ident(name) => match name.as_str() {
                "InstBits" => Ok(Expr::InstBits),
                "UNK" => {
                    self.expect(&Token::LParen)?;
                    if !matches!(self.peek(), Some(Token::Ident(_))) {
                        return Err(format!(
                            "UNK argument is not an identifier in formula {:?}",
                            self.formula
                        )
                        .into());
                    }
                    self.pos += 1;
                    self.expect(&Token::RParen)?;
                    Ok(Expr::Unk)
                }
                _ => operand_index(&name).map(Expr::Operand).ok_or_else(|| {
                    format!("unknown identifier {name:?} in formula {:?}", self.formula).into()
                }),
            },
            Token::LParen => {
                if matches!(self.peek(), Some(Token::Str(name)) if name == "shr") {
                    self.parse_shr()
                } else {
                    let inner = self.parse_or()?;
                    self.expect(&Token::RParen)?;
                    Ok(inner)
                }
            }
            found => Err(format!("unexpected {found:?} in formula {:?}", self.formula).into()),
        }
    }

    /// Parses `('shr', ('op', N), R)`, the right-shift atom the frozen generator emits for
    /// a right shift its `fmt` has no case for. The opening paren is already consumed, so the
    /// `'shr'` string is next. The operand is always the nested tuple `('op', N)`.
    fn parse_shr(&mut self) -> Result<Expr, Box<dyn Error>> {
        self.expect(&Token::Str("shr".to_owned()))?;
        self.expect(&Token::Comma)?;
        self.expect(&Token::LParen)?;
        self.expect(&Token::Str("op".to_owned()))?;
        self.expect(&Token::Comma)?;
        let operand = self.expect_num()?;
        self.expect(&Token::RParen)?;
        let op = u8::try_from(operand)
            .map_err(|_| format!("shr operand index {operand} does not fit a u8").to_owned())?;
        if usize::from(op) >= OPERAND_SLOTS {
            return Err(format!(
                "shr operand index {operand} is outside the {OPERAND_SLOTS} operand slots"
            )
            .into());
        }
        self.expect(&Token::Comma)?;
        let amount_value = self.expect_num()?;
        let amount = u32::try_from(amount_value)
            .map_err(|_| format!("shr amount {amount_value} does not fit a u32").to_owned())?;
        self.expect(&Token::RParen)?;
        Ok(Expr::Shr { op, amount })
    }
}

fn operand_index(name: &str) -> Option<u8> {
    let slot = name.strip_prefix("op")?;
    let index: u8 = slot.parse().ok()?;
    // Require the canonical spelling and a slot inside the operand array, so a typo like
    // "op01" or a slot like "op13" is rejected instead of aliasing or indexing out of range.
    (index.to_string() == slot && usize::from(index) < OPERAND_SLOTS).then_some(index)
}

/// Parses a whole formula and rejects trailing tokens.
fn parse_formula(formula: &str) -> Result<Expr, Box<dyn Error>> {
    let tokens = tokenize(formula)?;
    if tokens.is_empty() {
        return Err(format!("empty formula {formula:?}").into());
    }
    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
        formula,
    };
    let expr = parser.parse_or()?;
    if parser.pos != tokens.len() {
        return Err(format!("trailing tokens in formula {formula:?}").into());
    }
    Ok(expr)
}

fn contains_unk(expr: &Expr) -> bool {
    match expr {
        Expr::Unk => true,
        Expr::Operand(_) | Expr::InstBits | Expr::Const(_) | Expr::Shr { .. } => false,
        Expr::And(left, right) | Expr::Shl(left, right) | Expr::Or(left, right) => {
            contains_unk(left) || contains_unk(right)
        }
    }
}

/// Flattens the top-level `|` chain into its terms.
fn flatten_or(expr: &Expr) -> Vec<&Expr> {
    match expr {
        Expr::Or(left, right) => {
            let mut terms = flatten_or(left);
            terms.extend(flatten_or(right));
            terms
        }
        other => vec![other],
    }
}

/// Splits a formula into the `InstBits` base and bitfield moves. The base must equal the
/// opcode's `InstBits`, which is what `encode_vi` ORs in, so a mismatch is an error.
fn decompose(expr: &Expr, instbits: u64, formula: &str) -> Result<Vec<Move>, Box<dyn Error>> {
    let mut base = 0u64;
    let mut has_instbits = false;
    let mut moves = Vec::new();
    for term in flatten_or(expr) {
        match term {
            Expr::InstBits => has_instbits = true,
            Expr::Const(value) => base |= *value,
            Expr::Unk => {
                return Err(format!("UNK reached decompose in {formula:?}").into());
            }
            other => {
                if let Some(mv) = classify_move(other, formula)? {
                    moves.push(mv);
                }
            }
        }
    }
    let full_base = if has_instbits { base | instbits } else { base };
    if full_base != instbits {
        return Err(format!(
            "formula base {full_base:#x} does not match InstBits {instbits:#x} in {formula:?}"
        )
        .into());
    }
    Ok(moves)
}

fn expect_const(expr: &Expr, formula: &str) -> Result<u64, Box<dyn Error>> {
    match expr {
        Expr::Const(value) => Ok(*value),
        _ => Err(format!("expected a constant in {formula:?}").into()),
    }
}

fn expect_operand(expr: &Expr, formula: &str) -> Result<u8, Box<dyn Error>> {
    match expr {
        Expr::Operand(slot) => Ok(*slot),
        _ => Err(format!("expected an operand in {formula:?}").into()),
    }
}

/// Classifies one non-base term as a bitfield move, or `None` when it contributes nothing.
fn classify_move(term: &Expr, formula: &str) -> Result<Option<Move>, Box<dyn Error>> {
    match term {
        Expr::And(left, right) => {
            let mask = expect_const(right, formula)?;
            match left.as_ref() {
                Expr::Operand(op) => and_move(*op, mask),
                Expr::Shl(inner_left, inner_right) => {
                    let op = expect_operand(inner_left, formula)?;
                    let shift = expect_const(inner_right, formula)?;
                    and_shl_move(op, shift, mask)
                }
                Expr::Shr { op, amount } => shr_move(*op, *amount, mask),
                _ => Err(format!("unsupported `&` term in {formula:?}").into()),
            }
        }
        Expr::Shl(left, right) => {
            let shift = expect_const(right, formula)?;
            match left.as_ref() {
                Expr::Operand(op) => shl_op_move(*op, shift),
                Expr::And(inner_left, inner_right) => {
                    let op = expect_operand(inner_left, formula)?;
                    let mask = expect_const(inner_right, formula)?;
                    shl_and_move(op, mask, shift)
                }
                _ => Err(format!("unsupported `<<` term in {formula:?}").into()),
            }
        }
        _ => Err(format!("unsupported term in {formula:?}").into()),
    }
}

/// `(op & mask)`: place the mask's contiguous range at itself.
fn and_move(op: u8, mask: u64) -> Result<Option<Move>, Box<dyn Error>> {
    let Some((start, width)) = contiguous_mask(mask)? else {
        return Ok(None);
    };
    Ok(Some(Move {
        src: op,
        src_start: u8::try_from(start)?,
        width: u8::try_from(width)?,
        dst: u8::try_from(start)?,
    }))
}

/// `(op << shift) & mask`: the mask range picks which shifted bits survive. When the mask
/// starts below the shift, the surviving bits begin at the shift and are narrower.
fn and_shl_move(op: u8, shift: u64, mask: u64) -> Result<Option<Move>, Box<dyn Error>> {
    let Some((start, width)) = contiguous_mask(mask)? else {
        return Ok(None);
    };
    if shift >= 64 {
        return Ok(None);
    }
    let start = u64::from(start);
    let width = u64::from(width);
    if start >= shift {
        return Ok(Some(Move {
            src: op,
            src_start: u8::try_from(start - shift)?,
            width: u8::try_from(width)?,
            dst: u8::try_from(start)?,
        }));
    }
    if start + width > shift {
        return Ok(Some(Move {
            src: op,
            src_start: 0,
            width: u8::try_from(start + width - shift)?,
            dst: u8::try_from(shift)?,
        }));
    }
    Ok(None)
}

/// `(op & mask) << shift`: lift the mask range and move it up by the shift. Bits shifted
/// past bit 63 are lost, so the move narrows to the range that survives.
fn shl_and_move(op: u8, mask: u64, shift: u64) -> Result<Option<Move>, Box<dyn Error>> {
    let Some((start, width)) = contiguous_mask(mask)? else {
        return Ok(None);
    };
    let dst = u64::from(start).saturating_add(shift);
    if dst >= 64 {
        return Ok(None);
    }
    let width = u64::from(width).min(64 - dst);
    Ok(Some(Move {
        src: op,
        src_start: u8::try_from(start)?,
        width: u8::try_from(width)?,
        dst: u8::try_from(dst)?,
    }))
}

/// `op << shift` with no mask: the low `64 - shift` bits move up to `[shift, 64)`. A shift
/// of 64 or more yields zero, so there is nothing to move.
fn shl_op_move(op: u8, shift: u64) -> Result<Option<Move>, Box<dyn Error>> {
    if shift >= 64 {
        return Ok(None);
    }
    Ok(Some(Move {
        src: op,
        src_start: 0,
        width: u8::try_from(64 - shift)?,
        dst: u8::try_from(shift)?,
    }))
}

/// `(op >> amount) & mask`: extract from `amount` bits up and place at the mask's low bit.
/// Operand bits above bit 63 are shifted out, so the move narrows to the range that
/// survives the shift.
fn shr_move(op: u8, amount: u32, mask: u64) -> Result<Option<Move>, Box<dyn Error>> {
    let Some((start, width)) = contiguous_mask(mask)? else {
        return Ok(None);
    };
    let src_start = u64::from(start) + u64::from(amount);
    if src_start >= 64 {
        return Ok(None);
    }
    let width = u64::from(width).min(64 - src_start);
    Ok(Some(Move {
        src: op,
        src_start: u8::try_from(src_start)?,
        width: u8::try_from(width)?,
        dst: u8::try_from(start)?,
    }))
}

/// The low `width` bits of a u64, with `width == 64` returning the whole word so no shift
/// overflows. `contiguous_mask` and `apply_moves` share it. The `lg1xx-isa` encoder keeps an
/// independent copy in `apply_vi_moves`, pinned by its own width-64 test.
fn low_mask(width: u32) -> u64 {
    if width == 64 {
        u64::MAX
    } else {
        (1u64 << width) - 1
    }
}

/// The `(low, width)` of a contiguous run of mask bits, or `Ok(None)` when the mask is zero
/// and there is nothing to move. An error means the mask has gaps.
fn contiguous_mask(mask: u64) -> Result<Option<(u32, u32)>, Box<dyn Error>> {
    if mask == 0 {
        return Ok(None);
    }
    let low = mask.trailing_zeros();
    let shifted = mask >> low;
    let width = shifted.trailing_ones();
    if width != 64 && shifted != low_mask(width) {
        return Err(format!("mask {mask:#x} is not a contiguous bit range").into());
    }
    Ok(Some((low, width)))
}

/// Evaluates a parsed formula with the given operand values under 64-bit semantics. This
/// mirrors the formula text the closed compiler dumped, so the decomposed moves can be
/// checked against it.
fn eval_expr(expr: &Expr, operands: &[u64; OPERAND_SLOTS], instbits: u64) -> u64 {
    match expr {
        Expr::Operand(slot) => operands[usize::from(*slot)],
        Expr::InstBits => instbits,
        Expr::Const(value) => *value,
        // Unreachable in practice: contains_unk routes every UNK row to Unimplemented.
        Expr::Unk => 0,
        Expr::Shr { op, amount } => match *amount {
            amount if amount < 64 => operands[usize::from(*op)] >> amount,
            _ => 0,
        },
        Expr::And(left, right) => {
            eval_expr(left, operands, instbits) & eval_expr(right, operands, instbits)
        }
        Expr::Shl(left, right) => {
            let shift = eval_expr(right, operands, instbits);
            let value = eval_expr(left, operands, instbits);
            match u32::try_from(shift) {
                Ok(amount) if amount < 64 => value << amount,
                _ => 0,
            }
        }
        Expr::Or(left, right) => {
            eval_expr(left, operands, instbits) | eval_expr(right, operands, instbits)
        }
    }
}

/// Applies bitfield moves over the base, the same computation `encode_vi` performs in
/// `lg1xx-isa`, so the generated table can be checked to reproduce the formula. The move
/// constructors keep `src_start` and `dst` below 64 and `width` at most 64, so these shifts
/// stay in range.
fn apply_moves(base: u64, moves: &[Move], operands: &[u64; OPERAND_SLOTS]) -> u64 {
    let mut result = base;
    for mv in moves {
        let mask = low_mask(u32::from(mv.width));
        let value = (operands[usize::from(mv.src)] >> mv.src_start) & mask;
        result |= value << mv.dst;
    }
    result
}

/// The splitmix64 finalizer, spreading an LCG state over all 64 bits so the verification
/// operands cover the high bits a plain `state >> 11` draw would leave zero.
fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The LCG seed for a test seed value, so the verification and the shape test start from
/// the same stream.
fn lcg_seed(seed: u64) -> u64 {
    seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1
}

/// Fills one operand set from the LCG state and advances it, the shared draw behind
/// `verify_moves` and the `encode_vi` shape test.
fn next_operand_set(state: &mut u64) -> [u64; OPERAND_SLOTS] {
    std::array::from_fn(|_| {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        mix64(*state)
    })
}

/// Checks that the decomposed moves reproduce the formula under several operand sets:
/// evaluate the formula text and the moves independently and compare.
fn verify_moves(
    expr: &Expr,
    moves: &[Move],
    instbits: u64,
    formula: &str,
    seed: u64,
) -> Result<(), Box<dyn Error>> {
    let mut state = lcg_seed(seed);
    for _ in 0..4 {
        let operands = next_operand_set(&mut state);
        let expected = eval_expr(expr, &operands, instbits);
        let got = apply_moves(instbits, moves, &operands);
        if expected != got {
            return Err(format!(
                "moves do not reproduce {formula:?}: formula gives {expected:#018x}, moves give {got:#018x}"
            )
            .into());
        }
    }
    Ok(())
}

/// A name is usable as an enum variant when it is non-empty, starts with an ASCII
/// letter or underscore, and holds only ASCII letters, digits and underscores.
/// The workspace denies `non_ascii_idents`, so a Unicode name would fail the build.
/// Keywords are not rejected: no instruction mnemonic is a keyword, and a keyword
/// name would fail the build loudly.
fn is_plain_ident(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// A `u64` as `0x...` with underscores every four hex digits, or `0x0` for zero, so
/// the emitted literals stay readable to `clippy::unreadable_literal`.
fn hex_grouped(value: u64) -> String {
    let hex = format!("{value:x}");
    let len = hex.len();
    let mut out = String::with_capacity(len + len / 4 + 2);
    out.push_str("0x");
    for (index, digit) in hex.char_indices() {
        if index > 0 && (len - index) % 4 == 0 {
            out.push('_');
        }
        out.push(digit);
    }
    out
}

/// SHA-256 (FIPS 180-4) as lowercase hex, with the `H` and `K` constants derived from
/// the first primes so nothing is hand-copied. Shared with the parity corpus
/// manifest, which pins each blob's bytes.
#[expect(
    clippy::as_conversions,
    reason = "a usize slice length always fits the u64 SHA-256 bit count"
)]
pub(crate) fn sha256_hex(data: &[u8]) -> String {
    let primes = first_primes(64);
    let mut state = [0u32; 8];
    for (slot, prime) in state.iter_mut().zip(primes.iter()) {
        *slot = frac_bits(f64::from(*prime).sqrt());
    }
    // f64::cbrt precision varies by platform and libm. The 32-bit truncation is far
    // from the rounding boundary for these primes, and the standard vectors pin it.
    let keys: Vec<u32> = primes
        .iter()
        .map(|&prime| frac_bits(f64::from(prime).cbrt()))
        .collect();

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0x00);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());

    for block in message.chunks(64) {
        let mut schedule = [0u32; 64];
        for (word, chunk) in schedule.iter_mut().zip(block.chunks(4)) {
            *word = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for index in 16..64 {
            let sigma0 = schedule[index - 15].rotate_right(7)
                ^ schedule[index - 15].rotate_right(18)
                ^ (schedule[index - 15] >> 3);
            let sigma1 = schedule[index - 2].rotate_right(17)
                ^ schedule[index - 2].rotate_right(19)
                ^ (schedule[index - 2] >> 10);
            schedule[index] = schedule[index - 16]
                .wrapping_add(sigma0)
                .wrapping_add(schedule[index - 7])
                .wrapping_add(sigma1);
        }

        let mut working = state;
        for round in 0..64 {
            let sigma1 = working[4].rotate_right(6)
                ^ working[4].rotate_right(11)
                ^ working[4].rotate_right(25);
            let ch = (working[4] & working[5]) ^ (!working[4] & working[6]);
            let temp1 = working[7]
                .wrapping_add(sigma1)
                .wrapping_add(ch)
                .wrapping_add(keys[round])
                .wrapping_add(schedule[round]);
            let sigma0 = working[0].rotate_right(2)
                ^ working[0].rotate_right(13)
                ^ working[0].rotate_right(22);
            let maj =
                (working[0] & working[1]) ^ (working[0] & working[2]) ^ (working[1] & working[2]);
            let temp2 = sigma0.wrapping_add(maj);
            working[7] = working[6];
            working[6] = working[5];
            working[5] = working[4];
            working[4] = working[3].wrapping_add(temp1);
            working[3] = working[2];
            working[2] = working[1];
            working[1] = working[0];
            working[0] = temp1.wrapping_add(temp2);
        }

        for (state_word, working_word) in state.iter_mut().zip(working) {
            *state_word = state_word.wrapping_add(working_word);
        }
    }

    state
        .iter()
        .fold(String::with_capacity(64), |mut digest, word| {
            let _ = write!(digest, "{word:08x}");
            digest
        })
}

/// The first 32 bits of the fractional part of `x`, the SHA-256 constant rule.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the fractional part is in [0, 1), so the product is below 2^32 and fits u32"
)]
fn frac_bits(x: f64) -> u32 {
    const TWO_POW_32: f64 = 4_294_967_296.0;
    (x.fract() * TWO_POW_32) as u32
}

/// The first `count` primes, by trial division. The first 64 primes all fit in a
/// `u32`, which is the width `f64::from` accepts for the SHA-256 constants.
fn first_primes(count: usize) -> Vec<u32> {
    let mut primes = Vec::with_capacity(count);
    let mut candidate = 2u32;
    while primes.len() < count {
        if is_prime(candidate) {
            primes.push(candidate);
        }
        candidate += 1;
    }
    primes
}

fn is_prime(value: u32) -> bool {
    if value < 2 {
        return false;
    }
    if value.is_multiple_of(2) {
        return value == 2;
    }
    let mut divisor = 3u32;
    while divisor * divisor <= value {
        if value.is_multiple_of(divisor) {
            return false;
        }
        divisor += 2;
    }
    true
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;

    use super::{
        Expr, Move, OPCODE_COUNT, OPERAND_SLOTS, Opcode, and_move, and_shl_move, apply_moves,
        contiguous_mask, decompose, eval_expr, first_primes, frac_bits, hex_grouped,
        is_plain_ident, lcg_seed, low_mask, next_operand_set, operand_index, parse, parse_formula,
        parse_formula_rows, sha256_hex, shl_and_move, shl_op_move, shr_move, verify_moves,
    };

    #[test]
    fn sha256_matches_the_standard_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn sha256_handles_a_multi_block_input() {
        // 1,000,000 'a' bytes is a well-known SHA-256 vector that spans many blocks.
        assert_eq!(
            sha256_hex(&vec![b'a'; 1_000_000]),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn sha256_covers_the_padding_branches() {
        // 55 and 56 bytes hit the two padding residues the empty, "abc" and 1 MB
        // vectors miss: 55 needs no zero pad, and 56 is the smallest length whose
        // padding spills into a second block (63 zero pad bytes).
        assert_eq!(
            sha256_hex(&[b'a'; 55]),
            "9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318"
        );
        assert_eq!(
            sha256_hex(&[b'a'; 56]),
            "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a"
        );
    }

    #[test]
    fn constants_come_from_the_primes() {
        assert_eq!(first_primes(8), vec![2u32, 3, 5, 7, 11, 13, 17, 19]);
        // H0 is frac(sqrt(2)) * 2^32, the standard 0x6a09e667.
        assert_eq!(frac_bits(2f64.sqrt()), 0x6a09_e667);
    }

    #[test]
    fn plain_ident_rejects_bad_names() {
        assert!(is_plain_ident("V_ADD_F32_e64_vi"));
        assert!(is_plain_ident("_lead"));
        assert!(!is_plain_ident(""));
        assert!(!is_plain_ident("9lead"));
        assert!(!is_plain_ident("has-dash"));
        assert!(!is_plain_ident("has space"));
        assert!(!is_plain_ident("café"));
    }

    #[test]
    fn hex_grouping_keeps_readable_literals() {
        assert_eq!(hex_grouped(0), "0x0");
        assert_eq!(hex_grouped(0xe108_7000), "0xe108_7000");
        assert_eq!(hex_grouped(0xd115_0000), "0xd115_0000");
        assert_eq!(hex_grouped(1), "0x1");
        assert_eq!(hex_grouped(0xffff_ffff_ffff_ffff), "0xffff_ffff_ffff_ffff");
    }

    fn synthetic_tsv(numbers: &[u16]) -> String {
        numbers.iter().fold(String::new(), |mut tsv, number| {
            let _ = writeln!(tsv, "{number}\t0x0\tV_{number}");
            tsv
        })
    }

    #[test]
    fn parse_rejects_a_malformed_row() {
        let cases = [
            (b"notanumber\t0x0\tV_A\n".to_vec(), "bad opcode number"),
            (b"0\n".to_vec(), "missing InstBits"),
            (b"0\t0x0\n".to_vec(), "missing name"),
            (b"0\tnothex\tV_A\n".to_vec(), "bad InstBits"),
            (b"0\t0x0\t9lead\n".to_vec(), "not a plain Rust identifier"),
            (b"0\t0x0\tV_A\textra\n".to_vec(), "unexpected extra field"),
        ];
        for (tsv, expected) in cases {
            let err = parse(&tsv).unwrap_err().to_string();
            assert!(err.contains(expected), "{err} lacks {expected:?}");
        }
    }

    #[test]
    fn parse_rejects_a_wrong_row_count() {
        let tsv = synthetic_tsv(&(0..2u16).collect::<Vec<_>>());
        let err = parse(tsv.as_bytes()).unwrap_err().to_string();
        assert!(err.contains("expected 3669 opcodes"), "{err}");
    }

    #[test]
    fn parse_rejects_non_contiguous_numbers() {
        // 3669 rows, but 3668 is missing and 3669 is present, so the numbers skip.
        let numbers: Vec<u16> = (0..3668u16).chain([3669u16]).collect();
        let tsv = synthetic_tsv(&numbers);
        let err = parse(tsv.as_bytes()).unwrap_err().to_string();
        assert!(err.contains("not contiguous"), "{err}");
    }

    #[test]
    fn parse_accepts_a_contiguous_table() {
        // Rows arrive unsorted (100 and 200 swapped), so the test pins that parse
        // sorts by number and aligns the tables with the opcode numbers.
        let mut numbers = (0..3669u16).collect::<Vec<_>>();
        numbers.swap(100, 200);
        let tsv = synthetic_tsv(&numbers);
        let opcodes = parse(tsv.as_bytes()).unwrap();
        assert_eq!(opcodes.len(), 3669);
        assert_eq!(opcodes[100].number, 100);
        assert_eq!(opcodes[100].name, "V_100");
        assert_eq!(opcodes[200].number, 200);
        assert_eq!(opcodes[200].name, "V_200");
        assert_eq!(opcodes[1356].name, "V_1356");
        assert_eq!(opcodes[3668].number, 3668);
    }

    #[test]
    fn parse_formula_accepts_the_corpus_forms() {
        // The leaves and operators that appear in opcode_formulas.tsv.
        assert_eq!(parse_formula("InstBits").unwrap(), Expr::InstBits);
        assert_eq!(parse_formula("0x1234").unwrap(), Expr::Const(0x1234));
        assert_eq!(parse_formula("42").unwrap(), Expr::Const(42));
        assert_eq!(parse_formula("UNK(bl)").unwrap(), Expr::Unk);
        assert_eq!(parse_formula("UNK(call)").unwrap(), Expr::Unk);
        assert_eq!(
            parse_formula("('shr', ('op', 1), 1)").unwrap(),
            Expr::Shr { op: 1, amount: 1 }
        );
        assert_eq!(
            parse_formula("(op0 & 0xff) << 8").unwrap(),
            Expr::Shl(
                Box::new(Expr::And(
                    Box::new(Expr::Operand(0)),
                    Box::new(Expr::Const(0xff))
                )),
                Box::new(Expr::Const(8))
            )
        );
        // A real closed-form row (opcode 1356) parses to a non-UNK expression.
        let real = "(((op6 & 0x1) << 17) | ((((((op5 & 0xfff) | (op4 << 56)) | InstBits) | ((op2 & 0xff) << 32)) | ((op0 & 0xff) << 40)) | ((op3 & 0x7c) << 46)))";
        let expr = parse_formula(real).unwrap();
        assert!(!super::contains_unk(&expr));
    }

    #[test]
    fn parse_formula_rejects_malformed_input() {
        // Negative controls for the tokenizer and parser. Each case must fail with an error
        // whose message names the failure mode, not merely any non-empty string.
        let cases = [
            ("", "empty formula"),
            ("(op0 & 0xff", "unexpected end of formula"),
            ("op0 & 0xff)", "trailing tokens"),
            ("foo & 0xff", "unknown identifier"),
            ("op01 & 0xff", "unknown identifier"),
            ("op13 & 0xff", "unknown identifier"),
            ("op0 >> 1", "unexpected byte"),
            ("op0 & 0xff op1", "trailing tokens"),
            ("op0 | | op1", "unexpected"),
            // The shr tuple form must honor the same operand-slot bound as `opN`.
            ("('shr', ('op', 13), 1) & 0x1", "outside the"),
            // Literals must fail cleanly on overflow instead of wrapping or panicking.
            ("op0 & 18446744073709551617", "overflows u64"),
            ("op0 & 0x10000000000000000", "overflows u64"),
        ];
        for (case, expected) in cases {
            let err = parse_formula(case).unwrap_err().to_string();
            assert!(
                err.contains(expected),
                "{case:?} errored with {err:?}, expected it to contain {expected:?}"
            );
        }
    }

    #[test]
    fn decompose_produces_the_expected_moves() {
        // (op0 & 0xff) << 8 lifts op0's low byte to bits 8..15.
        let expr = parse_formula("(op0 & 0xff) << 8").unwrap();
        assert_eq!(
            decompose(&expr, 0, "(op0 & 0xff) << 8").unwrap(),
            vec![Move {
                src: 0,
                src_start: 0,
                width: 8,
                dst: 8
            }]
        );

        // A bare InstBits formula has no moves and the base matches.
        let expr = parse_formula("InstBits").unwrap();
        assert_eq!(decompose(&expr, 0xdead_beef, "InstBits").unwrap(), vec![]);

        // (op4 << 56) | InstBits keeps op4's low 8 bits at bits 56..63.
        let expr = parse_formula("(op4 << 56) | InstBits").unwrap();
        assert_eq!(
            decompose(&expr, 0, "(op4 << 56) | InstBits").unwrap(),
            vec![Move {
                src: 4,
                src_start: 0,
                width: 8,
                dst: 56
            }]
        );

        // The shr tuple form.
        let expr = parse_formula("('shr', ('op', 1), 1) & 0x3f | InstBits").unwrap();
        assert_eq!(
            decompose(&expr, 0, "shr").unwrap(),
            vec![Move {
                src: 1,
                src_start: 1,
                width: 6,
                dst: 0
            }]
        );
    }

    #[test]
    fn decompose_rejects_a_base_that_is_not_instbits() {
        // Negative control: a formula whose base disagrees with InstBits must fail, else
        // encode_vi would OR in the wrong base.
        let expr = parse_formula("(op0 & 0xff)").unwrap();
        let err = decompose(&expr, 0x100, "(op0 & 0xff)")
            .unwrap_err()
            .to_string();
        assert!(err.contains("does not match InstBits"), "{err}");

        let expr = parse_formula("0x200 | (op0 & 0xff)").unwrap();
        let err = decompose(&expr, 0x100, "0x200 | (op0 & 0xff)")
            .unwrap_err()
            .to_string();
        assert!(err.contains("does not match InstBits"), "{err}");
    }

    #[test]
    fn shl_op_move_uses_the_surviving_width() {
        // op << 8 keeps the low 56 bits at positions 8..63. A width of 64 would read bits
        // the shift drops, so this pins the 64 - shift width.
        assert_eq!(
            shl_op_move(3, 8).unwrap(),
            Some(Move {
                src: 3,
                src_start: 0,
                width: 56,
                dst: 8
            })
        );
        // Pins the shift-64 boundary.
        assert_eq!(shl_op_move(3, 64).unwrap(), None);
        assert_eq!(
            shl_op_move(3, 63).unwrap(),
            Some(Move {
                src: 3,
                src_start: 0,
                width: 1,
                dst: 63
            })
        );
    }

    #[test]
    fn shr_move_narrows_to_the_bits_the_shift_keeps() {
        // (op1 >> 62) & 0xff: only operand bits 62 and 63 survive the shift, so the move
        // is two bits wide, not eight.
        assert_eq!(
            shr_move(1, 62, 0xff).unwrap(),
            Some(Move {
                src: 1,
                src_start: 62,
                width: 2,
                dst: 0
            })
        );
        // A shift that pushes the whole range out contributes nothing.
        assert_eq!(shr_move(1, 64, 0xff).unwrap(), None);
    }

    #[test]
    fn and_shl_move_corrects_a_mask_that_starts_below_the_shift() {
        // (op0 << 4) & 0x3f: bits 0..3 of (op0 << 4) are zero, so only bits 4 and 5
        // survive, sourced from op0 bits 0 and 1.
        assert_eq!(
            and_shl_move(0, 4, 0x3f).unwrap(),
            Some(Move {
                src: 0,
                src_start: 0,
                width: 2,
                dst: 4
            })
        );
        // (op0 << 4) & 0x3f00: the mask (bits 8..13) sits entirely above the shift, so the
        // full six-bit width survives, sourced from op0 bits 4..9 and placed at bits 8..13.
        assert_eq!(
            and_shl_move(0, 4, 0x3f00).unwrap(),
            Some(Move {
                src: 0,
                src_start: 4,
                width: 6,
                dst: 8
            })
        );
        // A shift of 64 or more leaves nothing in the word, so no move.
        assert_eq!(and_shl_move(0, 64, 0xff).unwrap(), None);
    }

    #[test]
    fn shl_and_move_narrows_past_bit_63() {
        // (op0 & 0xff) << 60 would reach bit 67, so only bits 60..63 survive, width 4.
        assert_eq!(
            shl_and_move(0, 0xff, 60).unwrap(),
            Some(Move {
                src: 0,
                src_start: 0,
                width: 4,
                dst: 60
            })
        );
        // A shift landing the mask at bit 64 or past contributes no move.
        assert_eq!(shl_and_move(0, 0xff, 64).unwrap(), None);
    }

    #[test]
    fn and_move_drops_a_zero_mask() {
        assert_eq!(and_move(0, 0).unwrap(), None);
        assert_eq!(
            and_move(2, 0xf0).unwrap(),
            Some(Move {
                src: 2,
                src_start: 4,
                width: 4,
                dst: 4
            })
        );
    }

    #[test]
    fn contiguous_mask_rejects_gaps() {
        assert_eq!(contiguous_mask(0).unwrap(), None);
        assert_eq!(contiguous_mask(0xff).unwrap(), Some((0, 8)));
        assert_eq!(contiguous_mask(0xf0).unwrap(), Some((4, 4)));
        assert_eq!(contiguous_mask(u64::MAX).unwrap(), Some((0, 64)));
        assert!(contiguous_mask(0b101).is_err());
        assert!(contiguous_mask(0xff00_ff00).is_err());
    }

    #[test]
    fn low_mask_covers_the_whole_word_at_width_64() {
        assert_eq!(low_mask(0), 0);
        assert_eq!(low_mask(1), 1);
        assert_eq!(low_mask(16), 0xffff);
        assert_eq!(low_mask(63), u64::MAX >> 1);
        assert_eq!(low_mask(64), u64::MAX);
    }

    #[test]
    fn operand_index_is_canonical_and_bounded() {
        assert_eq!(operand_index("op0"), Some(0));
        assert_eq!(operand_index("op12"), Some(12));
        assert_eq!(operand_index("op13"), None); // past the operand array
        assert_eq!(operand_index("op01"), None); // non-canonical spelling
        assert_eq!(operand_index("op"), None);
        assert_eq!(operand_index("foo"), None);
    }

    #[test]
    fn verify_moves_accepts_the_moves_that_reproduce_the_formula() {
        let expr = parse_formula("(op0 & 0xff) << 8 | InstBits").unwrap();
        let moves = vec![Move {
            src: 0,
            src_start: 0,
            width: 8,
            dst: 8,
        }];
        verify_moves(&expr, &moves, 0, "(op0 & 0xff) << 8 | InstBits", 1).unwrap();
    }

    #[test]
    fn verify_moves_rejects_a_move_the_formula_does_not_have() {
        // The formula is just InstBits, so the correct encoding has no moves. A move that
        // ORs in all of op0 contradicts the formula for any non-zero op0, which the
        // deterministic seed always provides, so the checker must fail.
        let expr = parse_formula("InstBits").unwrap();
        let wrong = vec![Move {
            src: 0,
            src_start: 0,
            width: 64,
            dst: 0,
        }];
        let err = verify_moves(&expr, &wrong, 0, "InstBits", 7)
            .unwrap_err()
            .to_string();
        assert!(err.contains("do not reproduce"), "{err}");
    }

    #[test]
    fn eval_expr_and_apply_moves_agree_and_a_wrong_move_disagrees() {
        // Pins that eval_expr and apply_moves model the same 64-bit shift semantics on a
        // hand-picked operand, and that a wrong dst produces a different word.
        let expr = parse_formula("op4 << 56").unwrap();
        let mut ops = [0u64; OPERAND_SLOTS];
        ops[4] = 0x0000_0000_0000_00ef;
        assert_eq!(eval_expr(&expr, &ops, 0), 0xef00_0000_0000_0000);
        let correct = vec![Move {
            src: 4,
            src_start: 0,
            width: 8,
            dst: 56,
        }];
        assert_eq!(apply_moves(0, &correct, &ops), 0xef00_0000_0000_0000);
        let wrong = vec![Move {
            src: 4,
            src_start: 0,
            width: 8,
            dst: 0,
        }];
        assert_ne!(apply_moves(0, &wrong, &ops), 0xef00_0000_0000_0000);
    }

    fn read_isa(relative: &str) -> Vec<u8> {
        let paths = crate::Paths::locate().unwrap();
        std::fs::read(paths.repo.join(relative)).unwrap()
    }

    fn isa_numbers(relative: &str) -> Vec<u16> {
        let raw = read_isa(relative);
        let text = std::str::from_utf8(&raw).unwrap();
        text.lines()
            .map(str::trim_end)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter_map(|line| line.split('\t').next()?.parse().ok())
            .collect()
    }

    fn is_contiguous_range(numbers: &[u16]) -> bool {
        numbers.len() == OPCODE_COUNT
            && numbers
                .iter()
                .enumerate()
                .all(|(index, &number)| usize::from(number) == index)
    }

    fn read_opnames() -> std::collections::HashMap<u16, String> {
        let raw = read_isa("truth/isa/opnames.txt");
        let text = std::str::from_utf8(&raw).unwrap();
        text.lines()
            .map(str::trim_end)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter_map(|line| {
                let mut fields = line.split('\t');
                let number = fields.next()?.parse().ok()?;
                let name = fields.next()?;
                Some((number, name.to_owned()))
            })
            .collect()
    }

    fn a3_mismatches(
        opcodes: &[Opcode],
        opnames: &std::collections::HashMap<u16, String>,
    ) -> Vec<u16> {
        opcodes
            .iter()
            .filter(|op| opnames.get(&op.number) != Some(&op.name))
            .map(|op| op.number)
            .collect()
    }

    fn read_body_rows() -> Vec<(u16, String)> {
        let raw = read_isa("truth/isa/opcode_body_map.tsv");
        let text = std::str::from_utf8(&raw).unwrap();
        text.lines()
            .map(str::trim_end)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter_map(|line| {
                let mut fields = line.split('\t');
                let number = fields.next()?.parse().ok()?;
                let _name = fields.next()?;
                let body = fields.next()?;
                Some((number, body.to_owned()))
            })
            .collect()
    }

    fn bump_first_instbits(formulas: &[u8]) -> Vec<u8> {
        let text = std::str::from_utf8(formulas).unwrap();
        // Opcode 0 is the first row and its instbits.tsv value is 0x0, so its token is
        // `InstBits=0x0000000000000000`. Adding one makes the token disagree, the exact
        // mismatch B2 must catch.
        let updated = text.replacen(
            "InstBits=0x0000000000000000",
            "InstBits=0x0000000000000001",
            1,
        );
        assert_ne!(updated, text, "no zero InstBits= token to bump");
        updated.into_bytes()
    }

    #[test]
    fn gate_a1_instbits_rows_are_the_contiguous_range() {
        // A1 re-derived from instbits.tsv (truth/rules/verify-core.py:70).
        let numbers = isa_numbers(super::INSTBITS_TSV);
        assert!(
            is_contiguous_range(&numbers),
            "instbits.tsv must satisfy A1"
        );
        // Negative control: duplicating the last number drops 100 and breaks the range.
        let count = u16::try_from(OPCODE_COUNT).unwrap();
        let mut gapped: Vec<u16> = (0..count).collect();
        gapped[100] = gapped[usize::from(count) - 1];
        assert!(!is_contiguous_range(&gapped));
    }

    #[test]
    fn gate_a3_instbits_names_match_opnames() {
        // A3 re-derived (truth/rules/verify-core.py:93): every instbits number is in
        // opnames.txt with the same name, no missing and no mismatched.
        let opcodes = parse(&read_isa(super::INSTBITS_TSV)).unwrap();
        let opnames = read_opnames();
        assert_eq!(opcodes.len(), OPCODE_COUNT);
        assert_eq!(opnames.len(), OPCODE_COUNT);
        assert_eq!(a3_mismatches(&opcodes, &opnames), Vec::<u16>::new());
        // Negative control: renaming one entry makes that row a mismatch.
        let mut wrong = opnames.clone();
        wrong.insert(0, "NOT_THE_REAL_NAME".to_owned());
        assert_eq!(a3_mismatches(&opcodes, &wrong), vec![0]);
    }

    #[test]
    fn gate_b1_body_map_has_79_distinct_bodies() {
        // B1 re-derived (truth/rules/verify-core.py:100): 3669 contiguous rows with 79
        // distinct body addresses in field 3.
        let rows = read_body_rows();
        let numbers: Vec<u16> = rows.iter().map(|(number, _)| *number).collect();
        let bodies: std::collections::HashSet<&str> =
            rows.iter().map(|(_, body)| body.as_str()).collect();
        assert!(is_contiguous_range(&numbers), "body map must be contiguous");
        assert_eq!(bodies.len(), 79);
        // Negative control: one fresh body address on row 0 makes it 80 distinct, so the
        // 79-count assertion would fail on it.
        let mut extended = rows;
        extended[0].1 = "0xdeadbeef".to_owned();
        let extended_bodies: std::collections::HashSet<&str> =
            extended.iter().map(|(_, body)| body.as_str()).collect();
        assert_eq!(extended_bodies.len(), 80);
    }

    #[test]
    fn gate_b2_formula_instbits_agree_with_instbits_tsv() {
        // B2 re-derived (truth/rules/verify-core.py:118): 3669 contiguous formula rows,
        // every InstBits= token equal to instbits.tsv. parse_formula_rows returns Err on
        // any mismatch.
        let opcodes = parse(&read_isa(super::INSTBITS_TSV)).unwrap();
        let rows = parse_formula_rows(&read_isa(super::FORMULAS_TSV), &opcodes).unwrap();
        assert_eq!(rows.len(), OPCODE_COUNT);
        // Negative control: bumping the first row's InstBits token off instbits.tsv's
        // value makes the agreement check fail.
        let broken = bump_first_instbits(&read_isa(super::FORMULAS_TSV));
        assert!(parse_formula_rows(&broken, &opcodes).is_err());
    }

    #[test]
    fn operand_slots_pins_the_generator_copy_to_the_lg1xx_isa_owner() {
        // `lg1xx-isa` owns `OPERAND_SLOTS` for the public `encode_vi` signature and the
        // generator mirrors it. This pins the two copies together, so neither can drift on
        // its own without failing here.
        assert_eq!(OPERAND_SLOTS, lg1xx_isa::OPERAND_SLOTS);
    }

    #[test]
    fn generated_tables_match_a_fresh_decomposition_of_the_formulas() {
        // The checked-in `VI_MOVES` and `INSTBITS` are what `encode_vi` reads, so re-derive
        // them from the TSVs and compare, tying the shipped tables to the formulas.
        let opcodes = parse(&read_isa(super::INSTBITS_TSV)).unwrap();
        let rows = parse_formula_rows(&read_isa(super::FORMULAS_TSV), &opcodes).unwrap();
        for (index, row) in rows.iter().enumerate() {
            assert_eq!(lg1xx_isa::INSTBITS[index], opcodes[index].instbits);
            match row {
                super::FormulaRow::Moves(moves) => {
                    let expected: Vec<lg1xx_isa::ViMove> = moves
                        .iter()
                        .map(|mv| lg1xx_isa::ViMove(mv.src, mv.src_start, mv.width, mv.dst))
                        .collect();
                    assert_eq!(
                        lg1xx_isa::VI_MOVES[index],
                        Some(expected.as_slice()),
                        "VI_MOVES row {index} does not match the fresh decomposition"
                    );
                }
                super::FormulaRow::Unimplemented => {
                    assert_eq!(
                        lg1xx_isa::VI_MOVES[index],
                        None,
                        "row {index} should be UNK"
                    );
                }
            }
        }
    }

    fn formula_text_for(number: u16) -> String {
        let raw = read_isa(super::FORMULAS_TSV);
        let text = std::str::from_utf8(&raw).unwrap();
        text.lines()
            .map(str::trim_end)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .find_map(|line| {
                let mut fields = line.split('\t');
                if fields.next()?.parse::<u16>().ok()? != number {
                    return None;
                }
                fields.next_back().map(|formula| (*formula).to_owned())
            })
            .expect("a formula row for the number")
    }

    fn seeded_operands(seed: u64) -> [u64; OPERAND_SLOTS] {
        let mut state = lcg_seed(seed);
        next_operand_set(&mut state)
    }

    #[test]
    fn encode_vi_matches_eval_expr_for_opcodes_covering_the_move_shapes() {
        // The shipped `encode_vi` is a second copy of the move loop, so run it over real
        // opcodes whose formulas exercise dst > 0, src_start > 0, the shr tuple, a maskless
        // shl and several moves at once, and compare against the formula semantics that
        // `eval_expr` models. The operand draws span the full 64 bits.
        let cases = [
            (lg1xx_isa::McOpcode::BUFFER_ATOMIC_ADD_BOTHEN_RTN_vi, 1356),
            (lg1xx_isa::McOpcode::S_BUFFER_LOAD_DWORDX16_IMM_vi, 3099),
            (lg1xx_isa::McOpcode::V_XOR_B32_e64_vi, 3668),
        ];
        let opcodes = parse(&read_isa(super::INSTBITS_TSV)).unwrap();
        for (opcode, number) in cases {
            let expr = parse_formula(&formula_text_for(number)).unwrap();
            let instbits = opcodes[usize::from(number)].instbits;
            for seed in 0..16u64 {
                let operands = seeded_operands(seed);
                let expected = eval_expr(&expr, &operands, instbits);
                let got = lg1xx_isa::encode_vi(opcode, &operands).unwrap();
                assert_eq!(got, expected, "opcode {number} diverges at seed {seed}");
            }
        }
    }
}
