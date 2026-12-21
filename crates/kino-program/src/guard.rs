//! Every loop in a program ends: a per-pixel count of turns, shared by all its loops, breaks out
//! of a loop once it runs out, so a mistake costs one slow frame and never a hung GPU.

use naga::{
    AddressSpace, BinaryOperator, Block, Expression, Function, GlobalVariable, Handle, Literal,
    MemoryDecorations, Module, Range, Scalar, Span, Statement, Type, TypeInner,
};

fn count_turn(
    function: &mut Function,
    counter: Handle<GlobalVariable>,
    limit: u32,
) -> Vec<Statement> {
    let span = Span::UNDEFINED;
    let exprs = &mut function.expressions;
    let pointer = exprs.append(Expression::GlobalVariable(counter), span);
    let one = exprs.append(Expression::Literal(Literal::U32(1)), span);
    let limit = exprs.append(Expression::Literal(Literal::U32(limit)), span);
    let turns = exprs.append(Expression::Load { pointer }, span);
    let next = exprs.append(
        Expression::Binary {
            op: BinaryOperator::Add,
            left: turns,
            right: one,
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
) -> Block {
    let mut out = Block::with_capacity(block.len());
    for (statement, span) in block.span_into_iter() {
        let kept = match statement {
            Statement::Block(inner) => {
                Statement::Block(guard_block(inner, function, counter, limit))
            }
            Statement::If {
                condition,
                accept,
                reject,
            } => Statement::If {
                condition,
                accept: guard_block(accept, function, counter, limit),
                reject: guard_block(reject, function, counter, limit),
            },
            Statement::Switch { selector, cases } => Statement::Switch {
                selector,
                cases: cases
                    .into_iter()
                    .map(|mut case| {
                        case.body = guard_block(case.body, function, counter, limit);
                        case
                    })
                    .collect(),
            },
            Statement::Loop {
                body,
                continuing,
                break_if,
            } => {
                let mut counted = Block::from_vec(count_turn(function, counter, limit));
                let mut body = guard_block(body, function, counter, limit);
                counted.append(&mut body);
                Statement::Loop {
                    body: counted,
                    continuing: guard_block(continuing, function, counter, limit),
                    break_if,
                }
            }
            other => other,
        };
        out.push(kept, span);
    }
    out
}

/// Adds the turn count to every loop of every function in `module`.
pub(crate) fn limit_loops(module: &mut Module, limit: u32) {
    let ty = module.types.insert(
        Type {
            name: None,
            inner: TypeInner::Scalar(Scalar::U32),
        },
        Span::UNDEFINED,
    );
    let counter = module.global_variables.append(
        GlobalVariable {
            name: Some("k_turns".to_string()),
            space: AddressSpace::Private,
            binding: None,
            ty,
            init: None,
            memory_decorations: MemoryDecorations::empty(),
        },
        Span::UNDEFINED,
    );
    let guard = |function: &mut Function| {
        let body = std::mem::take(&mut function.body);
        function.body = guard_block(body, function, counter, limit);
    };
    module.functions.iter_mut().for_each(|(_, f)| guard(f));
    module
        .entry_points
        .iter_mut()
        .for_each(|entry| guard(&mut entry.function));
}
