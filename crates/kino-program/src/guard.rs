//! Every program ends in bounded time. A per-pixel count of turns, shared by all its loops, breaks
//! out of a loop once it runs out, and a turn that does more work counts as more turns. Work
//! outside loops (functions that call functions) is added up before the program is accepted.

use std::collections::HashMap;

use naga::{
    AddressSpace, BinaryOperator, Block, Expression, Function, GlobalVariable, Handle, Literal,
    MemoryDecorations, Module, Range, Scalar, Span, Statement, Type, TypeInner,
};

/// Work of one loop turn, in shader operations. A turn with more counts as several.
const TURN_WORK: u64 = 200;

/// The variable of `prelude.wgsl` that holds a pixel's turns.
const COUNTER: &str = "k_turns";

type Works = HashMap<Handle<Function>, u64>;

/// Operations `block` runs when every branch runs and every loop turns once. Inner loops count
/// their own turns, so `loops: false` leaves them out.
fn work_of(block: &Block, function: &Function, works: &Works, loops: bool) -> u64 {
    let inner = |b: &Block| work_of(b, function, works, loops);
    block.iter().fold(0_u64, |sum, statement| {
        sum.saturating_add(match statement {
            Statement::Emit(range) => range
                .clone()
                .map(|h| match function.expressions[h] {
                    Expression::ImageSample { .. } | Expression::ImageLoad { .. } => 8,
                    _ => 1,
                })
                .sum(),
            Statement::Call { function: f, .. } => works.get(f).copied().unwrap_or(0) + 1,
            Statement::Block(b) => inner(b),
            Statement::If { accept, reject, .. } => inner(accept).saturating_add(inner(reject)),
            Statement::Switch { cases, .. } => cases
                .iter()
                .fold(0, |s, c| s.saturating_add(inner(&c.body))),
            Statement::Loop {
                body, continuing, ..
            } if loops => inner(body).saturating_add(inner(continuing)),
            _ => 0,
        })
    })
}

fn count_turn(
    function: &mut Function,
    counter: Handle<GlobalVariable>,
    limit: u32,
    cost: u32,
) -> Vec<Statement> {
    let span = Span::UNDEFINED;
    let exprs = &mut function.expressions;
    let pointer = exprs.append(Expression::GlobalVariable(counter), span);
    let cost = exprs.append(Expression::Literal(Literal::U32(cost)), span);
    let limit = exprs.append(Expression::Literal(Literal::U32(limit)), span);
    let turns = exprs.append(Expression::Load { pointer }, span);
    let next = exprs.append(
        Expression::Binary {
            op: BinaryOperator::Add,
            left: turns,
            right: cost,
        },
        span,
    );
    let spent = exprs.append(
        Expression::Binary {
            op: BinaryOperator::Greater,
            left: next,
            right: limit,
        },
        span,
    );
    vec![
        Statement::Emit(Range::new_from_bounds(turns, spent)),
        Statement::Store {
            pointer,
            value: next,
        },
        Statement::If {
            condition: spent,
            accept: Block::from_vec(vec![Statement::Break]),
            reject: Block::new(),
        },
    ]
}

fn guard_block(
    block: Block,
    function: &mut Function,
    counter: Handle<GlobalVariable>,
    limit: u32,
    works: &Works,
) -> Block {
    let mut out = Block::with_capacity(block.len());
    for (statement, span) in block.span_into_iter() {
        let kept = match statement {
            Statement::Block(inner) => {
                Statement::Block(guard_block(inner, function, counter, limit, works))
            }
            Statement::If {
                condition,
                accept,
                reject,
            } => Statement::If {
                condition,
                accept: guard_block(accept, function, counter, limit, works),
                reject: guard_block(reject, function, counter, limit, works),
            },
            Statement::Switch { selector, cases } => Statement::Switch {
                selector,
                cases: cases
                    .into_iter()
                    .map(|mut case| {
                        case.body = guard_block(case.body, function, counter, limit, works);
                        case
                    })
                    .collect(),
            },
            Statement::Loop {
                body,
                continuing,
                break_if,
            } => {
                let work = work_of(&body, function, works, false).saturating_add(work_of(
                    &continuing,
                    function,
                    works,
                    false,
                ));
                let cost = (work / TURN_WORK).clamp(1, u64::from(limit)) as u32;
                let mut counted = Block::from_vec(count_turn(function, counter, limit, cost));
                let mut body = guard_block(body, function, counter, limit, works);
                counted.append(&mut body);
                Statement::Loop {
                    body: counted,
                    continuing: guard_block(continuing, function, counter, limit, works),
                    break_if,
                }
            }
            other => other,
        };
        out.push(kept, span);
    }
    out
}

/// Adds the turn count to every loop of every function in `module`, and gives the most work an
/// entry point does outside its loops' extra turns.
pub(crate) fn limit_loops(module: &mut Module, limit: u32) -> u64 {
    let ty = module.types.insert(
        Type {
            name: None,
            inner: TypeInner::Scalar(Scalar::U32),
        },
        Span::UNDEFINED,
    );
    let declared = module
        .global_variables
        .iter()
        .find(|(_, v)| v.name.as_deref() == Some(COUNTER))
        .map(|(handle, _)| handle);
    let counter = declared.unwrap_or_else(|| {
        module.global_variables.append(
            GlobalVariable {
                name: Some(COUNTER.to_string()),
                space: AddressSpace::Private,
                binding: None,
                ty,
                init: None,
                memory_decorations: MemoryDecorations::empty(),
            },
            Span::UNDEFINED,
        )
    });
    let guard = |function: &mut Function, works: &Works| {
        let work = work_of(&function.body, function, works, true);
        let body = std::mem::take(&mut function.body);
        function.body = guard_block(body, function, counter, limit, works);
        work
    };
    // naga keeps functions with the called ones first, so each cost is known when it is needed.
    let mut works = Works::new();
    for (handle, function) in module.functions.iter_mut() {
        let work = guard(function, &works);
        works.insert(handle, work);
    }
    module
        .entry_points
        .iter_mut()
        .map(|entry| guard(&mut entry.function, &works))
        .max()
        .unwrap_or(0)
}
