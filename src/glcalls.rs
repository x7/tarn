use serde::de::Visitor;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub struct Call {
    pub name: &'static str,
    pub takes: &'static str,
    pub kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Plain,
    Draw,
    Indexed,
    Special,
}

const fn plain(name: &'static str, takes: &'static str) -> Call {
    Call { name, takes, kind: Kind::Plain }
}

const fn special(name: &'static str, takes: &'static str) -> Call {
    Call { name, takes, kind: Kind::Special }
}

pub static CALLS: [Call; 175] = [
    plain("activeTexture", "i"),
    plain("attachShader", "PS"),
    plain("blendColor", "nnnn"),
    plain("blendEquation", "i"),
    plain("blendEquationSeparate", "ii"),
    plain("blendFunc", "ii"),
    plain("blendFuncSeparate", "iiii"),
    plain("clear", "i"),
    plain("clearColor", "nnnn"),
    plain("clearDepth", "n"),
    plain("clearStencil", "i"),
    plain("colorMask", "iiii"),
    plain("compileShader", "S"),
    plain("cullFace", "i"),
    plain("depthFunc", "i"),
    plain("depthMask", "i"),
    plain("depthRange", "nn"),
    plain("detachShader", "PS"),
    plain("disable", "i"),
    plain("enable", "i"),
    plain("finish", ""),
    plain("flush", ""),
    plain("framebufferRenderbuffer", "iiiR"),
    plain("framebufferTexture2D", "iiiTi"),
    plain("frontFace", "i"),
    plain("generateMipmap", "i"),
    plain("hint", "ii"),
    plain("lineWidth", "n"),
    plain("linkProgram", "P"),
    plain("polygonOffset", "nn"),
    plain("renderbufferStorage", "iiii"),
    plain("sampleCoverage", "ni"),
    plain("scissor", "iiii"),
    plain("stencilFunc", "iii"),
    plain("stencilFuncSeparate", "iiii"),
    plain("stencilMask", "i"),
    plain("stencilMaskSeparate", "ii"),
    plain("stencilOp", "iii"),
    plain("stencilOpSeparate", "iiii"),
    plain("texParameterf", "iin"),
    plain("texParameteri", "iii"),
    plain("uniform1f", "Un"),
    plain("uniform2f", "Unn"),
    plain("uniform3f", "Unnn"),
    plain("uniform4f", "Unnnn"),
    plain("uniform1i", "Ui"),
    plain("uniform2i", "Uii"),
    plain("uniform3i", "Uiii"),
    plain("uniform4i", "Uiiii"),
    plain("uniform1ui", "Ui"),
    plain("uniform2ui", "Uii"),
    plain("uniform3ui", "Uiii"),
    plain("uniform4ui", "Uiiii"),
    plain("useProgram", "P"),
    plain("validateProgram", "P"),
    plain("vertexAttrib1f", "in"),
    plain("vertexAttrib2f", "inn"),
    plain("vertexAttrib3f", "innn"),
    plain("vertexAttrib4f", "innnn"),
    plain("vertexAttribI4i", "iiiii"),
    plain("vertexAttribI4ui", "iiiii"),
    plain("viewport", "iiii"),
    plain("beginQuery", "iQ"),
    plain("beginTransformFeedback", "i"),
    plain("bindRenderbuffer", "iR"),
    plain("bindSampler", "iL"),
    plain("bindTexture", "iT"),
    plain("bindTransformFeedback", "iX"),
    plain("clearBufferfi", "iini"),
    plain("copyBufferSubData", "iiooo"),
    plain("endQuery", "i"),
    plain("endTransformFeedback", ""),
    plain("framebufferTextureLayer", "iiTii"),
    plain("pauseTransformFeedback", ""),
    plain("renderbufferStorageMultisample", "iiiii"),
    plain("resumeTransformFeedback", ""),
    plain("samplerParameterf", "Lin"),
    plain("samplerParameteri", "Lii"),
    plain("texStorage2D", "iiiii"),
    plain("texStorage3D", "iiiiii"),
    plain("uniformBlockBinding", "Pii"),
    plain("vertexAttribDivisor", "ii"),
    Call { name: "drawArrays", takes: "iii", kind: Kind::Draw },
    Call { name: "drawArraysInstanced", takes: "iiii", kind: Kind::Draw },
    Call { name: "drawElements", takes: "iiio", kind: Kind::Indexed },
    Call { name: "drawElementsInstanced", takes: "iiioi", kind: Kind::Indexed },
    Call { name: "drawRangeElements", takes: "iiiiio", kind: Kind::Indexed },
    special("createBuffer", "B"),
    special("createFramebuffer", "F"),
    special("createProgram", "P"),
    special("createQuery", "Q"),
    special("createRenderbuffer", "R"),
    special("createSampler", "L"),
    special("createShader", "Si"),
    special("createTexture", "T"),
    special("createTransformFeedback", "X"),
    special("createVertexArray", "V"),
    special("deleteBuffer", "B"),
    special("deleteFramebuffer", "F"),
    special("deleteProgram", "P"),
    special("deleteQuery", "Q"),
    special("deleteRenderbuffer", "R"),
    special("deleteSampler", "L"),
    special("deleteShader", "S"),
    special("deleteTexture", "T"),
    special("deleteTransformFeedback", "X"),
    special("deleteVertexArray", "V"),
    special("bindBuffer", "iB"),
    special("bindBufferBase", "iiB"),
    special("bindBufferRange", "iiBoo"),
    special("bindFramebuffer", "iF"),
    special("bindVertexArray", "V"),
    special("enableVertexAttribArray", "i"),
    special("disableVertexAttribArray", "i"),
    special("vertexAttribPointer", "iiiiio"),
    special("vertexAttribIPointer", "iiiio"),
    special("pixelStorei", "ii"),
    special("bindAttribLocation", "Pi*"),
    special("shaderSource", "S*"),
    special("transformFeedbackVaryings", "P*i"),
    special("bufferData", "i*i"),
    special("bufferSize", "ioi"),
    special("bufferSubData", "io*"),
    special("texImage2D", "iiiiiiii*"),
    special("texImage3D", "iiiiiiiii*"),
    special("texSubImage2D", "iiiiiiii*"),
    special("texSubImage3D", "iiiiiiiiii*"),
    special("texImage2DFrom", "iiiiiiiio"),
    special("texImage3DFrom", "iiiiiiiiio"),
    special("texSubImage2DFrom", "iiiiiiiio"),
    special("texSubImage3DFrom", "iiiiiiiiiio"),
    special("compressedTexImage2D", "iiiiii*"),
    special("compressedTexImage3D", "iiiiiii*"),
    special("compressedTexSubImage2D", "iiiiiii*"),
    special("compressedTexSubImage3D", "iiiiiiiii*"),
    special("copyTexImage2D", "iiiiiiii"),
    special("copyTexSubImage2D", "iiiiiiii"),
    special("copyTexSubImage3D", "iiiiiiiii"),
    special("uniformList", "Uii*"),
    special("uniformMatrix", "Uiii*"),
    special("clearBufferList", "iii*"),
    special("drawBuffers", "*"),
    special("invalidateFramebuffer", "i*"),
    special("invalidateSubFramebuffer", "i*iiii"),
    special("readBuffer", "i"),
    special("blitFramebuffer", "iiiiiiiiii"),
    special("fenceSync", "Y"),
    special("deleteSync", "Y"),
    special("readPixelsTo", "iiiiiio"),
    special("getError", ""),
    special("getLimits", ""),
    special("getNumbers", "iii"),
    special("getBinding", "iii"),
    special("isEnabled", "i"),
    special("checkFramebufferStatus", "i"),
    special("getShader", "S"),
    special("describeProgram", "P"),
    special("getShaderPrecisionFormat", "ii"),
    special("getTexParameter", "iii"),
    special("getSamplerParameter", "Lii"),
    special("getRenderbufferParameter", "ii"),
    special("getBufferParameter", "ii"),
    special("getFramebufferAttachmentParameter", "iii"),
    special("getVertexAttrib", "ii"),
    special("getUniform", "PUii"),
    special("getFragDataLocation", "P*"),
    special("getQueryParameter", "Qi"),
    special("getQuery", "ii"),
    special("clientWaitSync", "Yin"),
    special("getSyncStatus", "Y"),
    special("getInternalformatSamples", "ii"),
    special("getBufferSubData", "ioo"),
    special("readPixels", "iiiiii"),
    special("getTransformFeedbackVarying", "Pi"),
    special("getIndexedNumber", "iii"),
];

#[derive(Clone, Default)]
pub struct Bulk(pub Vec<u8>);

impl Serialize for Bulk {
    fn serialize<S: Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        out.serialize_bytes(&self.0)
    }
}

struct BulkVisitor;

impl<'de> Visitor<'de> for BulkVisitor {
    type Value = Bulk;

    fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        out.write_str("bytes")
    }

    fn visit_bytes<E>(self, bytes: &[u8]) -> Result<Bulk, E> {
        Ok(Bulk(bytes.to_vec()))
    }
}

impl<'de> Deserialize<'de> for Bulk {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Bulk, D::Error> {
        from.deserialize_bytes(BulkVisitor)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Command {
    pub call: u16,
    pub numbers: Vec<f64>,
    pub bytes: Bulk,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Shape {
    pub width: u32,
    pub height: u32,
    pub has_alpha: bool,
    pub has_depth: bool,
    pub has_stencil: bool,
    pub is_smooth: bool,
    pub keeps: bool,
    pub is_second: bool,
}

#[derive(Serialize, Deserialize)]
pub enum ToGpu {
    Open { canvas: u32, shape: Shape },
    Resize { canvas: u32, width: u32, height: u32 },
    Run { canvas: u32, commands: Vec<Command>, wants_reply: bool },
    Show { canvas: u32, is_final: bool },
    Close { canvas: u32 },
}

#[derive(Default, Serialize, Deserialize)]
pub struct Reply {
    pub numbers: Vec<f64>,
    pub text: String,
    pub bytes: Bulk,
}

#[derive(Serialize, Deserialize)]
pub enum FromGpu {
    Opened { is_open: bool, is_hardware: bool, extensions: String },
    Reply(Reply),
    Shown { width: u32, height: u32 },
    Lost,
}
