//! Recursive-descent parser for AQL (`parse_aql`).

use axiom_core::{Atom, Identity};

use crate::ast::{
    AggFunc, CompareOp, FilterExpr, FilterRhs, FindQuery, FrameExpr, OrderBySpec, PatternAtom,
    PatternTerm, ProjectionItem, QueryStmt,
};
use crate::error::QueryError;
use crate::lexer::{Token, TokenKind, tokenize};

/// Parses an AQL query string into a typed [`QueryStmt`] AST.
pub fn parse_aql(input: &str) -> Result<QueryStmt, QueryError> {
    let tokens = tokenize(input)?;
    let mut parser = Parser { tokens, pos: 0 };
    let stmt = parser.parse_stmt()?;
    if !matches!(parser.peek_kind(), TokenKind::Eof) {
        let tok = parser.peek();
        return Err(QueryError::Parse {
            line: tok.line,
            col: tok.col,
            msg: format!("unexpected trailing token {:?}", tok.kind),
        });
    }
    Ok(stmt)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        self.tokens
            .get(self.pos)
            .unwrap_or_else(|| self.tokens.last().expect("eof token present"))
    }

    fn peek_kind(&self) -> &TokenKind {
        &self.peek().kind
    }

    fn bump(&mut self) -> Token {
        let tok = self.peek().clone();
        if self.pos < self.tokens.len().saturating_sub(1) {
            self.pos += 1;
        }
        tok
    }

    fn expect(&mut self, expected: &TokenKind) -> Result<Token, QueryError> {
        let tok = self.peek().clone();
        if &tok.kind == expected {
            Ok(self.bump())
        } else {
            Err(QueryError::Parse {
                line: tok.line,
                col: tok.col,
                msg: format!("expected {expected:?}, found {:?}", tok.kind),
            })
        }
    }

    fn expect_string(&mut self, ctx: &str) -> Result<String, QueryError> {
        let tok = self.bump();
        match tok.kind {
            TokenKind::Str(s) => Ok(s),
            other => Err(QueryError::Parse {
                line: tok.line,
                col: tok.col,
                msg: format!("expected string for {ctx}, found {other:?}"),
            }),
        }
    }

    fn expect_ref_lit(&mut self, ctx: &str) -> Result<String, QueryError> {
        let tok = self.bump();
        match tok.kind {
            TokenKind::RefLit(s) => Ok(s),
            other => Err(QueryError::Parse {
                line: tok.line,
                col: tok.col,
                msg: format!("expected @\"label\" for {ctx}, found {other:?}"),
            }),
        }
    }

    fn expect_var(&mut self, ctx: &str) -> Result<String, QueryError> {
        let tok = self.bump();
        match tok.kind {
            TokenKind::Var(v) => Ok(v),
            other => Err(QueryError::Parse {
                line: tok.line,
                col: tok.col,
                msg: format!("expected variable ?name for {ctx}, found {other:?}"),
            }),
        }
    }

    fn expect_ident(&mut self, ctx: &str) -> Result<String, QueryError> {
        let tok = self.bump();
        match tok.kind {
            TokenKind::Ident(s) | TokenKind::Str(s) => Ok(s),
            // Allow common keywords when used explicitly as role names.
            TokenKind::Count => Ok("count".to_owned()),
            TokenKind::Sum => Ok("sum".to_owned()),
            TokenKind::Avg => Ok("avg".to_owned()),
            TokenKind::Min => Ok("min".to_owned()),
            TokenKind::Max => Ok("max".to_owned()),
            TokenKind::At => Ok("at".to_owned()),
            other => Err(QueryError::Parse {
                line: tok.line,
                col: tok.col,
                msg: format!("expected identifier for {ctx}, found {other:?}"),
            }),
        }
    }

    fn parse_stmt(&mut self) -> Result<QueryStmt, QueryError> {
        let mut is_explain = false;
        while matches!(self.peek_kind(), TokenKind::Explain) {
            self.bump();
            is_explain = true;
        }
        let stmt = match self.peek_kind() {
            TokenKind::Find => Ok(QueryStmt::Find(self.parse_find()?)),
            TokenKind::Diff => self.parse_diff(),
            TokenKind::Lineage => {
                self.bump();
                self.expect(&TokenKind::LParen)?;
                let label = self.expect_ref_lit("LINEAGE assertion")?;
                let frame = if matches!(self.peek_kind(), TokenKind::In) {
                    self.bump();
                    self.expect_string("LINEAGE frame")?
                } else {
                    "frame:main".to_owned()
                };
                self.expect(&TokenKind::RParen)?;
                Ok(QueryStmt::Lineage {
                    assertion_label: label,
                    frame,
                })
            }
            TokenKind::Impact => {
                self.bump();
                self.expect(&TokenKind::LParen)?;
                let label = self.expect_ref_lit("IMPACT assertion")?;
                let frame = if matches!(self.peek_kind(), TokenKind::In) {
                    self.bump();
                    self.expect_string("IMPACT frame")?
                } else {
                    "frame:main".to_owned()
                };
                self.expect(&TokenKind::RParen)?;
                Ok(QueryStmt::Impact {
                    assertion_label: label,
                    frame,
                })
            }
            TokenKind::Timeline => {
                self.bump();
                self.expect(&TokenKind::LParen)?;
                let label = self.expect_ref_lit("TIMELINE entity")?;
                let frame = if matches!(self.peek_kind(), TokenKind::In) {
                    self.bump();
                    self.expect_string("TIMELINE frame")?
                } else {
                    "frame:main".to_owned()
                };
                self.expect(&TokenKind::RParen)?;
                Ok(QueryStmt::Timeline {
                    entity_label: label,
                    frame,
                })
            }
            other => {
                let tok = self.peek();
                Err(QueryError::Parse {
                    line: tok.line,
                    col: tok.col,
                    msg: format!(
                        "expected FIND, DIFF, LINEAGE, IMPACT, TIMELINE, or EXPLAIN, found {other:?}"
                    ),
                })
            }
        }?;
        if is_explain {
            Ok(QueryStmt::Explain(Box::new(stmt)))
        } else {
            Ok(stmt)
        }
    }

    fn parse_diff(&mut self) -> Result<QueryStmt, QueryError> {
        self.bump();
        self.expect(&TokenKind::LParen)?;
        let left = self.expect_string("DIFF left frame")?;
        self.expect(&TokenKind::Comma)?;
        let right = self.expect_string("DIFF right frame")?;
        self.expect(&TokenKind::RParen)?;
        Ok(QueryStmt::Diff { left, right })
    }

    fn parse_find(&mut self) -> Result<FindQuery, QueryError> {
        self.expect(&TokenKind::Find)?;
        let mut projections = Vec::new();
        loop {
            projections.push(self.parse_projection_item()?);
            if matches!(self.peek_kind(), TokenKind::Comma) {
                self.bump();
            } else {
                break;
            }
        }

        let frame = if matches!(self.peek_kind(), TokenKind::In) {
            self.bump();
            self.parse_frame_expr()?
        } else {
            FrameExpr::Named("frame:main".to_owned())
        };

        self.expect(&TokenKind::Where)?;
        let mut patterns = Vec::new();
        loop {
            patterns.push(self.parse_pattern()?);
            if matches!(self.peek_kind(), TokenKind::Comma) {
                self.bump();
            } else {
                break;
            }
        }

        let mut filters = Vec::new();
        if matches!(self.peek_kind(), TokenKind::Filter) {
            self.bump();
            loop {
                filters.push(self.parse_filter()?);
                if matches!(self.peek_kind(), TokenKind::And | TokenKind::Comma) {
                    self.bump();
                } else {
                    break;
                }
            }
        }

        let mut group_by = Vec::new();
        if matches!(self.peek_kind(), TokenKind::Group) {
            self.bump();
            self.expect(&TokenKind::By)?;
            loop {
                group_by.push(self.expect_var("GROUP BY")?);
                if matches!(self.peek_kind(), TokenKind::Comma) {
                    self.bump();
                } else {
                    break;
                }
            }
        }

        let order_by = if matches!(self.peek_kind(), TokenKind::Order) {
            self.bump();
            self.expect(&TokenKind::By)?;
            let var = self.expect_var("ORDER BY")?;
            let descending = match self.peek_kind() {
                TokenKind::Asc => {
                    self.bump();
                    false
                }
                TokenKind::Desc => {
                    self.bump();
                    true
                }
                _ => false,
            };
            Some(OrderBySpec { var, descending })
        } else {
            None
        };

        let limit = if matches!(self.peek_kind(), TokenKind::Limit) {
            self.bump();
            let tok = self.bump();
            match tok.kind {
                TokenKind::Int(n) if n >= 0 => Some(n as usize),
                other => {
                    return Err(QueryError::Parse {
                        line: tok.line,
                        col: tok.col,
                        msg: format!("expected non-negative integer for LIMIT, found {other:?}"),
                    });
                }
            }
        } else {
            None
        };

        Ok(FindQuery {
            projections,
            frame,
            patterns,
            filters,
            group_by,
            order_by,
            limit,
        })
    }

    fn parse_projection_item(&mut self) -> Result<ProjectionItem, QueryError> {
        let agg = match self.peek_kind() {
            TokenKind::Count => Some(AggFunc::Count),
            TokenKind::Sum => Some(AggFunc::Sum),
            TokenKind::Avg => Some(AggFunc::Avg),
            TokenKind::Min => Some(AggFunc::Min),
            TokenKind::Max => Some(AggFunc::Max),
            _ => None,
        };
        if let Some(func) = agg {
            self.bump();
            self.expect(&TokenKind::LParen)?;
            let var = self.expect_var("aggregate argument")?;
            self.expect(&TokenKind::RParen)?;
            Ok(ProjectionItem::Agg { func, var })
        } else {
            Ok(ProjectionItem::Var(self.expect_var("projection")?))
        }
    }

    fn parse_frame_expr(&mut self) -> Result<FrameExpr, QueryError> {
        if matches!(self.peek_kind(), TokenKind::Overlay) {
            self.bump();
            self.expect(&TokenKind::LParen)?;
            let mut frames = Vec::new();
            loop {
                frames.push(self.expect_string("OVERLAY frame")?);
                if matches!(self.peek_kind(), TokenKind::Comma) {
                    self.bump();
                } else {
                    break;
                }
            }
            self.expect(&TokenKind::RParen)?;
            return Ok(FrameExpr::Overlay(frames));
        }

        let name = self.expect_string("frame name")?;
        if matches!(self.peek_kind(), TokenKind::At) {
            self.bump();
            let tok = self.bump();
            let valid_at = match tok.kind {
                TokenKind::Int(v) => v,
                other => {
                    return Err(QueryError::Parse {
                        line: tok.line,
                        col: tok.col,
                        msg: format!("expected integer timestamp after AT, found {other:?}"),
                    });
                }
            };
            Ok(FrameExpr::At {
                frame: name,
                valid_at,
            })
        } else {
            Ok(FrameExpr::Named(name))
        }
    }

    fn parse_pattern(&mut self) -> Result<PatternAtom, QueryError> {
        self.expect(&TokenKind::LParen)?;
        let mut kind_opt: Option<String> = None;
        let mut bindings = Vec::new();

        loop {
            let key = self.expect_ident("pattern field")?;
            self.expect(&TokenKind::Colon)?;
            if key.eq_ignore_ascii_case("kind") {
                if kind_opt.is_some() {
                    let tok = self.peek();
                    return Err(QueryError::Parse {
                        line: tok.line,
                        col: tok.col,
                        msg: "duplicate 'kind' field in pattern".to_owned(),
                    });
                }
                kind_opt = Some(self.expect_string("pattern kind")?);
            } else {
                let term = self.parse_pattern_term()?;
                bindings.push((key, term));
            }
            if matches!(self.peek_kind(), TokenKind::Comma) {
                self.bump();
                if matches!(self.peek_kind(), TokenKind::RParen) {
                    break;
                }
            } else {
                break;
            }
        }
        self.expect(&TokenKind::RParen)?;

        let kind = kind_opt.ok_or_else(|| {
            let tok = self.peek();
            QueryError::Parse {
                line: tok.line,
                col: tok.col,
                msg: "pattern is missing required `kind: \"...\"` field".to_owned(),
            }
        })?;
        Ok(PatternAtom { kind, bindings })
    }

    fn parse_pattern_term(&mut self) -> Result<PatternTerm, QueryError> {
        match self.peek_kind() {
            TokenKind::Var(_) => Ok(PatternTerm::Var(self.expect_var("pattern binding")?)),
            _ => Ok(PatternTerm::Const(self.parse_atom_literal()?)),
        }
    }

    fn parse_atom_literal(&mut self) -> Result<Atom, QueryError> {
        let tok = self.bump();
        match tok.kind {
            TokenKind::Str(s) => Ok(Atom::utf8(s)),
            TokenKind::Int(n) => Ok(Atom::int64(n)),
            TokenKind::True => Ok(Atom::bool(true)),
            TokenKind::False => Ok(Atom::bool(false)),
            TokenKind::RefLit(label) => Ok(Atom::reference(Identity::from_label(&label))),
            other => Err(QueryError::Parse {
                line: tok.line,
                col: tok.col,
                msg: format!("expected literal atom, found {other:?}"),
            }),
        }
    }

    fn parse_filter(&mut self) -> Result<FilterExpr, QueryError> {
        let var = self.expect_var("FILTER left-hand side")?;
        let op_tok = self.bump();
        let op = match op_tok.kind {
            TokenKind::EqEq => CompareOp::Eq,
            TokenKind::NotEq => CompareOp::Neq,
            TokenKind::Lt => CompareOp::Lt,
            TokenKind::LtEq => CompareOp::LtEq,
            TokenKind::Gt => CompareOp::Gt,
            TokenKind::GtEq => CompareOp::GtEq,
            other => {
                return Err(QueryError::Parse {
                    line: op_tok.line,
                    col: op_tok.col,
                    msg: format!("expected comparison operator, found {other:?}"),
                });
            }
        };
        let rhs = match self.peek_kind() {
            TokenKind::Var(_) => FilterRhs::Var(self.expect_var("FILTER right-hand side")?),
            _ => FilterRhs::Const(self.parse_atom_literal()?),
        };
        Ok(FilterExpr { var, op, rhs })
    }
}
