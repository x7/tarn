use std::ffi::{CStr, CString, c_char, c_double, c_int, c_uchar, c_uint, c_void};
use std::ptr;

use serde::{Deserialize, Serialize};

use crate::messages::FontQuery;

type Pattern = c_void;
type CharSet = c_void;
type Config = c_void;

const MATCH_PATTERN: c_int = 0;
const SLANT_ITALIC: c_int = 100;

#[link(name = "fontconfig")]
unsafe extern "C" {
    fn FcPatternCreate() -> *mut Pattern;
    fn FcPatternDestroy(pattern: *mut Pattern);
    fn FcPatternAddString(pattern: *mut Pattern, object: *const c_char, value: *const c_uchar) -> c_int;
    fn FcPatternAddInteger(pattern: *mut Pattern, object: *const c_char, value: c_int) -> c_int;
    fn FcPatternAddDouble(pattern: *mut Pattern, object: *const c_char, value: c_double) -> c_int;
    fn FcPatternAddCharSet(pattern: *mut Pattern, object: *const c_char, value: *const CharSet) -> c_int;
    fn FcPatternGetString(
        pattern: *const Pattern,
        object: *const c_char,
        index: c_int,
        out: *mut *mut c_uchar,
    ) -> c_int;
    fn FcPatternGetInteger(pattern: *const Pattern, object: *const c_char, index: c_int, out: *mut c_int) -> c_int;
    fn FcPatternGetDouble(pattern: *const Pattern, object: *const c_char, index: c_int, out: *mut c_double) -> c_int;
    fn FcPatternGetCharSet(
        pattern: *const Pattern,
        object: *const c_char,
        index: c_int,
        out: *mut *mut CharSet,
    ) -> c_int;
    fn FcConfigSubstitute(config: *mut Config, pattern: *mut Pattern, kind: c_int) -> c_int;
    fn FcDefaultSubstitute(pattern: *mut Pattern);
    fn FcFontMatch(config: *mut Config, pattern: *mut Pattern, result: *mut c_int) -> *mut Pattern;
    fn FcCharSetCreate() -> *mut CharSet;
    fn FcCharSetDestroy(set: *mut CharSet);
    fn FcCharSetAddChar(set: *mut CharSet, ch: c_uint) -> c_int;
    fn FcCharSetHasChar(set: *const CharSet, ch: c_uint) -> c_int;
    fn FcWeightFromOpenTypeDouble(weight: c_double) -> c_double;
    fn FcWeightToOpenTypeDouble(weight: c_double) -> c_double;
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Match {
    pub path: String,
    pub index: u32,
    pub families: Vec<String>,
    pub weight: f32,
    pub italic: bool,
    pub variations: Vec<(String, f32)>,
    pub has_char: bool,
}

struct Owned(*mut Pattern);

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { FcPatternDestroy(self.0) };
    }
}

impl Owned {
    fn strings(&self, object: &CStr) -> Vec<String> {
        let mut found = Vec::new();
        let mut raw = ptr::null_mut();
        while unsafe { FcPatternGetString(self.0, object.as_ptr(), found.len() as c_int, &mut raw) } == 0 {
            let text = unsafe { CStr::from_ptr(raw as *const c_char) };
            found.push(text.to_string_lossy().into_owned());
        }

        found
    }

    fn integer(&self, object: &CStr) -> c_int {
        let mut value = 0;
        unsafe { FcPatternGetInteger(self.0, object.as_ptr(), 0, &mut value) };

        value
    }

    fn weight(&self) -> f32 {
        let mut value = 80.0;
        unsafe {
            FcPatternGetDouble(self.0, c"weight".as_ptr(), 0, &mut value);
            FcWeightToOpenTypeDouble(value) as f32
        }
    }

    fn covers(&self, ch: Option<char>) -> bool {
        let Some(ch) = ch else {
            return true;
        };

        let mut set = ptr::null_mut();
        let status = unsafe { FcPatternGetCharSet(self.0, c"charset".as_ptr(), 0, &mut set) };

        status == 0 && unsafe { FcCharSetHasChar(set, ch as c_uint) } != 0
    }
}

fn parse_variations(raw: &str) -> Vec<(String, f32)> {
    raw.split(',')
        .filter_map(|part| {
            let (tag, value) = part.split_once('=')?;

            Some((tag.trim().to_string(), value.trim().parse().ok()?))
        })
        .collect()
}

pub fn find(query: &FontQuery) -> Option<Match> {
    let family = CString::new(query.family.as_str()).ok()?;
    let pattern = Owned(unsafe { FcPatternCreate() });
    let found = unsafe {
        FcPatternAddString(pattern.0, c"family".as_ptr(), family.as_ptr() as *const c_uchar);
        FcPatternAddDouble(pattern.0, c"weight".as_ptr(), FcWeightFromOpenTypeDouble(query.weight as c_double));
        if query.italic {
            FcPatternAddInteger(pattern.0, c"slant".as_ptr(), SLANT_ITALIC);
        }

        if let Some(ch) = query.ch {
            let set = FcCharSetCreate();
            FcCharSetAddChar(set, ch as c_uint);
            FcPatternAddCharSet(pattern.0, c"charset".as_ptr(), set);
            FcCharSetDestroy(set);
        }

        FcConfigSubstitute(ptr::null_mut(), pattern.0, MATCH_PATTERN);
        FcDefaultSubstitute(pattern.0);
        let mut result = 0;
        FcFontMatch(ptr::null_mut(), pattern.0, &mut result)
    };

    if found.is_null() {
        return None;
    }

    let found = Owned(found);
    let variations = found.strings(c"fontvariations").first().map(|raw| parse_variations(raw)).unwrap_or_default();

    Some(Match {
        path: found.strings(c"file").into_iter().next()?,
        index: found.integer(c"index") as u32 & 0xffff,
        families: found.strings(c"family"),
        weight: found.weight(),
        italic: found.integer(c"slant") > 0,
        variations,
        has_char: found.covers(query.ch),
    })
}
