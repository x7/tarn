use std::cmp::Reverse;
use std::collections::{HashSet, VecDeque};

use wasmparser::{BinaryReader, FunctionBody, Operator, Parser, Payload, TypeRef};

#[derive(Default)]
pub struct Calls<'a> {
    imported: usize,
    bodies: Vec<&'a [u8]>,
    pub entrances: Vec<usize>,
}

impl<'a> Calls<'a> {
    pub fn of(wasm: &'a [u8]) -> Calls<'a> {
        let mut calls = Calls::default();
        for payload in Parser::new(0).parse_all(wasm).map_while(Result::ok) {
            calls.note(payload);
        }

        let imported = calls.imported;
        calls.entrances = calls.entrances.iter().filter_map(|index| index.checked_sub(imported)).collect();

        calls
    }

    fn note(&mut self, payload: Payload<'a>) {
        match payload {
            Payload::ImportSection(imports) => {
                let is_function = |ty: &TypeRef| matches!(ty, TypeRef::Func(_) | TypeRef::FuncExact(_));
                self.imported = imports.into_imports().map_while(Result::ok).filter(|import| is_function(&import.ty)).count();
            }
            Payload::StartSection { func, .. } => self.entrances.push(func as usize),
            Payload::ExportSection(exports) => {
                let functions = exports.into_iter().map_while(Result::ok).filter(|export| export.kind == wasmparser::ExternalKind::Func);
                self.entrances.extend(functions.map(|export| export.index as usize));
            }
            Payload::CodeSectionEntry(body) => self.bodies.push(body.as_bytes()),
            _ => {}
        }
    }

    fn from(&self, function: usize) -> Vec<usize> {
        let Some(body) = self.bodies.get(function) else {
            return Vec::new();
        };

        let body = FunctionBody::new(BinaryReader::new(body, 0));
        let operators = body.get_operators_reader().into_iter().flatten().map_while(Result::ok);
        let callees = operators.filter_map(|operator| match operator {
            Operator::Call { function_index } | Operator::ReturnCall { function_index } => Some(function_index as usize),
            _ => None,
        });

        callees.filter_map(|callee| callee.checked_sub(self.imported)).collect()
    }

    pub fn giants(&self, least: usize) -> Vec<usize> {
        let mut giants: Vec<usize> = (0..self.bodies.len()).filter(|index| self.bodies[*index].len() >= least).collect();
        giants.sort_by_key(|index| Reverse(self.bodies[*index].len()));

        giants
    }

    pub fn reach(&self, starts: &[usize], most: usize) -> Vec<usize> {
        let mut seen: HashSet<usize> = starts.iter().copied().collect();
        let mut queue: VecDeque<usize> = starts.iter().copied().collect();
        let mut found = Vec::new();
        while let Some(function) = queue.pop_front().filter(|_| found.len() < most) {
            found.push(function);
            queue.extend(self.from(function).into_iter().filter(|callee| seen.insert(*callee)));
        }

        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_are_followed_in_order() {
        let wasm = wat::parse_str(
            r#"(module (import "a" "b" (func $out)) (func $lone) (func $first (export "go") (call $second) (call $out) (call $third))
               (func $second (call $fourth)) (func $third (call $first)) (func $fourth))"#,
        );
        let wasm = wasm.unwrap();
        let calls = Calls::of(&wasm);

        assert_eq!(calls.entrances, [1]);
        assert_eq!(calls.reach(&calls.entrances, 10), [1, 2, 3, 4]);
        assert_eq!(calls.reach(&[1], 2), [1, 2]);
        assert_eq!(calls.reach(&[0], 10), [0]);
        assert_eq!(calls.giants(4), [1, 2, 3]);
    }
}
