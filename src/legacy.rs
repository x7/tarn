use std::collections::HashMap;

use wasm_encoder::reencode::{self, Reencode, RoundtripReencoder};
use wasm_encoder::{BlockType, Catch, CodeSection, Function, HeapType, Instruction, Module, RefType, TypeSection, ValType};
use wasmparser::{self, FunctionBody, Operator, Parser, Payload, TypeRef, Validator, WasmFeatures};

type Outcome<T> = Result<T, reencode::Error>;
type Shape = (Vec<ValType>, Vec<ValType>);

const THROWN: ValType = ValType::Ref(RefType { nullable: true, heap_type: HeapType::Abstract { shared: false, ty: wasm_encoder::AbstractHeapType::Exn } });

#[derive(Default)]
struct Attempt {
    ty: Option<BlockType>,
    catches: Vec<Option<u32>>,
    keeps: bool,
    is_target: bool,
    target: Option<Landing>,
}

#[derive(Clone, Copy)]
enum Landing {
    Outside,
    Attempt(usize),
}

#[derive(Default)]
struct Plan {
    attempts: Vec<Attempt>,
    lands_outside: bool,
}

#[derive(Clone, Copy)]
struct Scope {
    attempt: Option<usize>,
    is_catching: bool,
}

struct Frame {
    label: u32,
    outer: u32,
    landing: u32,
    attempt: Option<usize>,
    caught: usize,
    slot: u32,
}

#[derive(Default)]
struct Translator {
    shapes: Vec<Option<Shape>>,
    tags: Vec<u32>,
    extra: Vec<Shape>,
    places: HashMap<Shape, u32>,
}

fn is_old(operator: &Operator) -> bool {
    matches!(operator, Operator::Try { .. } | Operator::Catch { .. } | Operator::CatchAll | Operator::Rethrow { .. } | Operator::Delegate { .. })
}

fn is_old_body(body: &FunctionBody) -> wasmparser::Result<bool> {
    let mut reader = body.get_operators_reader()?;
    while !reader.eof() {
        if is_old(&reader.read()?) {
            return Ok(true);
        }
    }

    Ok(false)
}

fn opens_block(operator: &Operator) -> bool {
    matches!(operator, Operator::Block { .. } | Operator::Loop { .. } | Operator::If { .. } | Operator::TryTable { .. })
}

fn landing_from(scopes: &[Scope], depth: u32) -> Landing {
    let reach = scopes.len().saturating_sub(depth as usize);
    let found = scopes[..reach].iter().rev().find(|scope| scope.attempt.is_some() && !scope.is_catching);

    found.and_then(|scope| scope.attempt).map_or(Landing::Outside, Landing::Attempt)
}

fn scope_at(scopes: &mut [Scope], depth: u32) -> Option<&mut Scope> {
    let at = scopes.len().checked_sub(1 + depth as usize)?;

    scopes.get_mut(at)
}

impl Plan {
    fn read(body: &FunctionBody) -> Outcome<Plan> {
        let mut plan = Plan::default();
        let mut scopes = vec![Scope { attempt: None, is_catching: false }];
        let mut reader = body.get_operators_reader()?;
        while !reader.eof() {
            plan.note(&mut scopes, &reader.read()?)?;
        }

        Ok(plan)
    }

    fn note(&mut self, scopes: &mut Vec<Scope>, operator: &Operator) -> Outcome<()> {
        if opens_block(operator) {
            scopes.push(Scope { attempt: None, is_catching: false });
        }

        match operator {
            Operator::Try { blockty } => {
                let ty = Some(RoundtripReencoder.block_type(*blockty)?);
                self.attempts.push(Attempt { ty, ..Attempt::default() });
                scopes.push(Scope { attempt: Some(self.attempts.len() - 1), is_catching: false });
            }
            Operator::Catch { tag_index } => self.catch(scopes, Some(*tag_index)),
            Operator::CatchAll => self.catch(scopes, None),
            Operator::Rethrow { relative_depth } => {
                let kept = scope_at(scopes, *relative_depth).and_then(|scope| scope.attempt);
                kept.into_iter().for_each(|at| self.attempts[at].keeps = true);
            }
            Operator::Delegate { relative_depth } => {
                let own = scopes.pop().and_then(|scope| scope.attempt);
                let target = landing_from(scopes, *relative_depth);
                own.into_iter().for_each(|at| self.attempts[at].target = Some(target));
                match target {
                    Landing::Outside => self.lands_outside = true,
                    Landing::Attempt(at) => self.attempts[at].is_target = true,
                }
            }
            Operator::End => drop(scopes.pop()),
            _ => {}
        }

        Ok(())
    }

    fn catch(&mut self, scopes: &mut [Scope], tag: Option<u32>) {
        let Some(scope) = scopes.last_mut() else {
            return;
        };

        scope.is_catching = true;
        scope.attempt.into_iter().for_each(|at| self.attempts[at].catches.push(tag));
    }
}

impl Translator {
    fn learn(&mut self, bytes: &[u8]) -> Outcome<Vec<Plan>> {
        let mut plans = Vec::new();
        for payload in Parser::new(0).parse_all(bytes) {
            match payload? {
                Payload::TypeSection(section) => {
                    for group in section {
                        group?.into_types().try_for_each(|ty| self.learn_type(ty))?;
                    }
                }
                Payload::ImportSection(section) => {
                    for import in section.into_imports() {
                        if let TypeRef::Tag(tag) = import?.ty {
                            self.tags.push(tag.func_type_idx);
                        }
                    }
                }
                Payload::TagSection(section) => {
                    for tag in section {
                        self.tags.push(tag?.func_type_idx);
                    }
                }
                Payload::CodeSectionEntry(body) => plans.push(Plan::read(&body)?),
                _ => {}
            }
        }

        plans.iter().for_each(|plan| self.collect(plan));

        Ok(plans)
    }

    fn learn_type(&mut self, ty: wasmparser::SubType) -> Outcome<()> {
        let shape = match &ty.composite_type.inner {
            wasmparser::CompositeInnerType::Func(func) => {
                let list = |types: &[wasmparser::ValType]| types.iter().map(|ty| RoundtripReencoder.val_type(*ty)).collect::<Outcome<Vec<_>>>();

                Some((list(func.params())?, list(func.results())?))
            }
            _ => None,
        };
        self.shapes.push(shape);

        Ok(())
    }

    fn params_of(&self, ty: BlockType) -> Vec<ValType> {
        match ty {
            BlockType::FunctionType(at) => self.shapes[at as usize].clone().unwrap_or_default().0,
            _ => Vec::new(),
        }
    }

    fn catch_shape(&self, attempt: &Attempt, tag: Option<u32>) -> Shape {
        let params = attempt.ty.map(|ty| self.params_of(ty)).unwrap_or_default();
        let thrown = tag.map(|tag| self.params_of(BlockType::FunctionType(self.tags[tag as usize]))).unwrap_or_default();
        let kept = attempt.keeps.then_some(THROWN);

        (params, thrown.into_iter().chain(kept).collect())
    }

    fn landing_shape(&self, attempt: &Attempt) -> Shape {
        (attempt.ty.map(|ty| self.params_of(ty)).unwrap_or_default(), vec![THROWN])
    }

    fn collect(&mut self, plan: &Plan) {
        for attempt in &plan.attempts {
            let caught = attempt.catches.iter().map(|tag| self.catch_shape(attempt, *tag));
            let shapes: Vec<Shape> = caught.chain(attempt.is_target.then(|| self.landing_shape(attempt))).collect();
            shapes.into_iter().for_each(|shape| self.reserve(shape));
        }
    }

    fn reserve(&mut self, shape: Shape) {
        let is_short = shape.0.is_empty() && shape.1.len() < 2;
        if is_short || self.places.contains_key(&shape) {
            return;
        }

        self.places.insert(shape.clone(), (self.shapes.len() + self.extra.len()) as u32);
        self.extra.push(shape);
    }

    fn block(&self, shape: Shape) -> BlockType {
        if let Some(at) = self.places.get(&shape) {
            return BlockType::FunctionType(*at);
        }

        shape.1.first().map_or(BlockType::Empty, |ty| BlockType::Result(*ty))
    }

    fn translate(&self, body: &FunctionBody, plan: &Plan) -> Outcome<Function> {
        let mut locals = Vec::new();
        for pair in body.get_locals_reader()? {
            let (count, ty) = pair?;
            locals.push((count, RoundtripReencoder.val_type(ty)?));
        }

        let kept = plan.attempts.iter().filter(|attempt| attempt.keeps).count() as u32;
        locals.push((kept, THROWN));

        Ok(Function::new(locals))
    }
}

struct Writer<'a> {
    translator: &'a Translator,
    plan: &'a Plan,
    out: Function,
    frames: Vec<Frame>,
    open: u32,
    met: usize,
    next_slot: u32,
}

impl Writer<'_> {
    fn put(&mut self, instruction: Instruction) {
        self.out.instruction(&instruction);
    }

    fn enter(&mut self, instruction: Instruction) -> u32 {
        self.put(instruction);
        self.open += 1;

        self.open - 1
    }

    fn leave(&mut self) {
        self.put(Instruction::End);
        self.open -= 1;
    }

    fn reach(&self, label: u32) -> u32 {
        self.open - 1 - label
    }

    fn depth(&self, depth: u32) -> u32 {
        self.reach(self.frames[self.frames.len() - 1 - depth as usize].label)
    }

    fn plain(&mut self, label: u32) {
        self.frames.push(Frame { label, outer: label, landing: 0, attempt: None, caught: 0, slot: 0 });
    }

    fn land(&mut self, shape: Shape) -> u32 {
        self.enter(Instruction::Block(self.translator.block(shape)))
    }

    fn attempt(&mut self) {
        let at = self.met;
        self.met += 1;
        let (translator, plan) = (self.translator, self.plan);
        let attempt = &plan.attempts[at];
        let ty = attempt.ty.unwrap_or(BlockType::Empty);
        let outer = self.enter(Instruction::Block(ty));
        for tag in attempt.catches.iter().rev() {
            self.enter(Instruction::Block(translator.block(translator.catch_shape(attempt, *tag))));
        }

        let caught = attempt.catches.iter().enumerate().map(|(label, tag)| catch(*tag, label as u32, attempt.keeps));
        let mut catches: Vec<Catch> = caught.collect();
        if let Some(target) = attempt.target {
            let label = match target {
                Landing::Outside => 1,
                Landing::Attempt(at) => self.frames.iter().find(|frame| frame.attempt == Some(at)).map_or(1, |frame| frame.landing),
            };
            catches.push(Catch::AllRef { label: self.reach(label) });
        }

        let label = self.enter(Instruction::TryTable(ty, catches.into()));
        let landing = match attempt.is_target {
            true => self.land(translator.landing_shape(attempt)),
            false => 0,
        };
        let slot = self.next_slot;
        self.next_slot += attempt.keeps as u32;
        self.frames.push(Frame { label, outer, landing, attempt: Some(at), caught: 0, slot });
    }

    fn finish_body(&mut self) {
        let Some(frame) = self.frames.last() else {
            return;
        };

        if frame.landing > 0 {
            self.put(Instruction::Br(1));
            self.leave();
            self.put(Instruction::ThrowRef);
        }

        self.leave();
    }

    fn catch(&mut self) {
        let Some(frame) = self.frames.last() else {
            return;
        };

        let (outer, slot) = (frame.outer, frame.slot);
        if frame.caught == 0 {
            self.finish_body();
        }

        self.put(Instruction::Br(self.reach(outer)));
        self.leave();
        let Some(frame) = self.frames.last_mut() else {
            return;
        };

        frame.caught += 1;
        frame.label = outer;
        if frame.attempt.is_some_and(|at| self.plan.attempts[at].keeps) {
            self.put(Instruction::LocalSet(slot));
        }
    }

    fn end(&mut self) {
        let is_body = self.frames.last().is_some_and(|frame| frame.attempt.is_some() && frame.caught == 0);
        if is_body {
            self.finish_body();
        }

        if self.frames.len() == 1 && self.plan.lands_outside {
            self.put(Instruction::Return);
            self.leave();
            self.put(Instruction::ThrowRef);
        }

        self.frames.pop();
        self.leave();
    }

    fn write(&mut self, operator: Operator) -> Outcome<()> {
        match operator {
            Operator::Try { .. } => self.attempt(),
            Operator::Catch { .. } | Operator::CatchAll => self.catch(),
            Operator::End | Operator::Delegate { .. } => self.end(),
            Operator::Rethrow { relative_depth } => {
                let slot = self.frames[self.frames.len() - 1 - relative_depth as usize].slot;
                self.put(Instruction::LocalGet(slot));
                self.put(Instruction::ThrowRef);
            }
            operator => return self.pass(operator),
        }

        Ok(())
    }

    fn pass(&mut self, operator: Operator) -> Outcome<()> {
        let is_block = opens_block(&operator);
        let mut instruction = RoundtripReencoder.instruction(operator)?;
        self.aim(&mut instruction);
        if !is_block {
            self.put(instruction);
            return Ok(());
        }

        let label = self.enter(instruction);
        self.plain(label);

        Ok(())
    }

    fn aim(&self, instruction: &mut Instruction) {
        match instruction {
            Instruction::Br(depth) | Instruction::BrIf(depth) | Instruction::BrOnNull(depth) | Instruction::BrOnNonNull(depth) => {
                *depth = self.depth(*depth);
            }
            Instruction::BrOnCast { relative_depth, .. } | Instruction::BrOnCastFail { relative_depth, .. } => {
                *relative_depth = self.depth(*relative_depth);
            }
            Instruction::BrTable(targets, depth) => {
                targets.to_mut().iter_mut().for_each(|target| *target = self.depth(*target));
                *depth = self.depth(*depth);
            }
            Instruction::TryTable(_, catches) => catches.to_mut().iter_mut().for_each(|catch| match catch {
                Catch::One { label, .. } | Catch::OneRef { label, .. } | Catch::All { label } | Catch::AllRef { label } => *label = self.depth(*label),
            }),
            _ => {}
        }
    }
}

fn catch(tag: Option<u32>, label: u32, keeps: bool) -> Catch {
    match (tag, keeps) {
        (Some(tag), true) => Catch::OneRef { tag, label },
        (Some(tag), false) => Catch::One { tag, label },
        (None, true) => Catch::AllRef { label },
        (None, false) => Catch::All { label },
    }
}

struct Rewriter {
    translator: Translator,
    plans: Vec<Plan>,
    owners: Vec<u32>,
    met: usize,
}

impl Rewriter {
    fn first_free_local(&self, body: &FunctionBody) -> Outcome<u32> {
        let params = self.translator.params_of(BlockType::FunctionType(self.owners[self.met])).len() as u32;
        let mut count = params;
        for pair in body.get_locals_reader()? {
            count += pair?.0;
        }

        Ok(count)
    }
}

impl Reencode for Rewriter {
    type Error = std::convert::Infallible;

    fn parse_type_section(&mut self, types: &mut TypeSection, section: wasmparser::TypeSectionReader<'_>) -> Outcome<()> {
        reencode::utils::parse_type_section(self, types, section)?;
        for (params, results) in &self.translator.extra {
            types.ty().function(params.iter().copied(), results.iter().copied());
        }

        Ok(())
    }

    fn parse_function_section(&mut self, functions: &mut wasm_encoder::FunctionSection, section: wasmparser::FunctionSectionReader<'_>) -> Outcome<()> {
        self.owners = section.clone().into_iter().collect::<wasmparser::Result<_>>()?;

        reencode::utils::parse_function_section(self, functions, section)
    }

    fn parse_custom_section(&mut self, _: &mut Module, _: wasmparser::CustomSectionReader<'_>) -> Outcome<()> {
        Ok(())
    }

    fn parse_function_body(&mut self, code: &mut CodeSection, body: FunctionBody<'_>) -> Outcome<()> {
        let next_slot = self.first_free_local(&body)?;
        let plan = &self.plans[self.met];
        self.met += 1;
        if plan.attempts.is_empty() {
            code.raw(body.as_bytes());
            return Ok(());
        }

        let out = self.translator.translate(&body, plan)?;
        let mut writer = Writer { translator: &self.translator, plan, out, frames: Vec::new(), open: 1, met: 0, next_slot };
        writer.plain(0);
        if plan.lands_outside {
            writer.land((Vec::new(), vec![THROWN]));
        }

        let mut reader = body.get_operators_reader()?;
        while !reader.eof() {
            writer.write(reader.read()?)?;
        }

        code.function(&writer.out);

        Ok(())
    }
}

fn is_old_module(bytes: &[u8]) -> bool {
    let bodies = Parser::new(0).parse_all(bytes).map_while(Result::ok).filter_map(|payload| match payload {
        Payload::CodeSectionEntry(body) => Some(body),
        _ => None,
    });

    bodies.into_iter().any(|body| is_old_body(&body).unwrap_or(false))
}

pub fn modernise(bytes: &[u8]) -> Result<Option<Vec<u8>>, String> {
    if !is_old_module(bytes) {
        return Ok(None);
    }

    let features = WasmFeatures::default() | WasmFeatures::LEGACY_EXCEPTIONS;
    Validator::new_with_features(features).validate_all(bytes).map_err(|error| error.to_string())?;

    rewrite(bytes).map(Some).map_err(|error| error.to_string())
}

fn rewrite(bytes: &[u8]) -> Outcome<Vec<u8>> {
    let mut translator = Translator::default();
    let plans = translator.learn(bytes)?;
    let mut module = Module::new();
    Rewriter { translator, plans, owners: Vec::new(), met: 0 }.parse_core_module(&mut module, Parser::new(0), bytes)?;

    Ok(module.finish())
}
