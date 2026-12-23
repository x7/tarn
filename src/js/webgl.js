const glNames = `
DEPTH_BUFFER_BIT:100 STENCIL_BUFFER_BIT:400 COLOR_BUFFER_BIT:4000 POINTS:0 LINES:1 LINE_LOOP:2 LINE_STRIP:3 TRIANGLES:4
TRIANGLE_STRIP:5 TRIANGLE_FAN:6 ZERO:0 ONE:1 SRC_COLOR:300 ONE_MINUS_SRC_COLOR:301 SRC_ALPHA:302 ONE_MINUS_SRC_ALPHA:303
DST_ALPHA:304 ONE_MINUS_DST_ALPHA:305 DST_COLOR:306 ONE_MINUS_DST_COLOR:307 SRC_ALPHA_SATURATE:308 FUNC_ADD:8006
BLEND_EQUATION:8009 BLEND_EQUATION_RGB:8009 BLEND_EQUATION_ALPHA:883d FUNC_SUBTRACT:800a FUNC_REVERSE_SUBTRACT:800b
BLEND_DST_RGB:80c8 BLEND_SRC_RGB:80c9 BLEND_DST_ALPHA:80ca BLEND_SRC_ALPHA:80cb CONSTANT_COLOR:8001
ONE_MINUS_CONSTANT_COLOR:8002 CONSTANT_ALPHA:8003 ONE_MINUS_CONSTANT_ALPHA:8004 BLEND_COLOR:8005 ARRAY_BUFFER:8892
ELEMENT_ARRAY_BUFFER:8893 ARRAY_BUFFER_BINDING:8894 ELEMENT_ARRAY_BUFFER_BINDING:8895 STREAM_DRAW:88e0 STATIC_DRAW:88e4
DYNAMIC_DRAW:88e8 BUFFER_SIZE:8764 BUFFER_USAGE:8765 CURRENT_VERTEX_ATTRIB:8626 FRONT:404 BACK:405 FRONT_AND_BACK:408
CULL_FACE:b44 BLEND:be2 DITHER:bd0 STENCIL_TEST:b90 DEPTH_TEST:b71 SCISSOR_TEST:c11 POLYGON_OFFSET_FILL:8037
SAMPLE_ALPHA_TO_COVERAGE:809e SAMPLE_COVERAGE:80a0 NO_ERROR:0 INVALID_ENUM:500 INVALID_VALUE:501 INVALID_OPERATION:502
OUT_OF_MEMORY:505 CW:900 CCW:901 LINE_WIDTH:b21 ALIASED_POINT_SIZE_RANGE:846d ALIASED_LINE_WIDTH_RANGE:846e
CULL_FACE_MODE:b45 FRONT_FACE:b46 DEPTH_RANGE:b70 DEPTH_WRITEMASK:b72 DEPTH_CLEAR_VALUE:b73 DEPTH_FUNC:b74
STENCIL_CLEAR_VALUE:b91 STENCIL_FUNC:b92 STENCIL_FAIL:b94 STENCIL_PASS_DEPTH_FAIL:b95 STENCIL_PASS_DEPTH_PASS:b96
STENCIL_REF:b97 STENCIL_VALUE_MASK:b93 STENCIL_WRITEMASK:b98 STENCIL_BACK_FUNC:8800 STENCIL_BACK_FAIL:8801
STENCIL_BACK_PASS_DEPTH_FAIL:8802 STENCIL_BACK_PASS_DEPTH_PASS:8803 STENCIL_BACK_REF:8ca3 STENCIL_BACK_VALUE_MASK:8ca4
STENCIL_BACK_WRITEMASK:8ca5 VIEWPORT:ba2 SCISSOR_BOX:c10 COLOR_CLEAR_VALUE:c22 COLOR_WRITEMASK:c23 UNPACK_ALIGNMENT:cf5
PACK_ALIGNMENT:d05 MAX_TEXTURE_SIZE:d33 MAX_VIEWPORT_DIMS:d3a SUBPIXEL_BITS:d50 RED_BITS:d52 GREEN_BITS:d53 BLUE_BITS:d54
ALPHA_BITS:d55 DEPTH_BITS:d56 STENCIL_BITS:d57 POLYGON_OFFSET_UNITS:2a00 POLYGON_OFFSET_FACTOR:8038 TEXTURE_BINDING_2D:8069
SAMPLE_BUFFERS:80a8 SAMPLES:80a9 SAMPLE_COVERAGE_VALUE:80aa SAMPLE_COVERAGE_INVERT:80ab COMPRESSED_TEXTURE_FORMATS:86a3
DONT_CARE:1100 FASTEST:1101 NICEST:1102 GENERATE_MIPMAP_HINT:8192 BYTE:1400 UNSIGNED_BYTE:1401 SHORT:1402
UNSIGNED_SHORT:1403 INT:1404 UNSIGNED_INT:1405 FLOAT:1406 DEPTH_COMPONENT:1902 ALPHA:1906 RGB:1907 RGBA:1908 LUMINANCE:1909
LUMINANCE_ALPHA:190a UNSIGNED_SHORT_4_4_4_4:8033 UNSIGNED_SHORT_5_5_5_1:8034 UNSIGNED_SHORT_5_6_5:8363 FRAGMENT_SHADER:8b30
VERTEX_SHADER:8b31 MAX_VERTEX_ATTRIBS:8869 MAX_VERTEX_UNIFORM_VECTORS:8dfb MAX_VARYING_VECTORS:8dfc
MAX_COMBINED_TEXTURE_IMAGE_UNITS:8b4d MAX_VERTEX_TEXTURE_IMAGE_UNITS:8b4c MAX_TEXTURE_IMAGE_UNITS:8872
MAX_FRAGMENT_UNIFORM_VECTORS:8dfd SHADER_TYPE:8b4f DELETE_STATUS:8b80 LINK_STATUS:8b82 VALIDATE_STATUS:8b83
ATTACHED_SHADERS:8b85 ACTIVE_UNIFORMS:8b86 ACTIVE_ATTRIBUTES:8b89 SHADING_LANGUAGE_VERSION:8b8c CURRENT_PROGRAM:8b8d
NEVER:200 LESS:201 EQUAL:202 LEQUAL:203 GREATER:204 NOTEQUAL:205 GEQUAL:206 ALWAYS:207 KEEP:1e00 REPLACE:1e01 INCR:1e02
DECR:1e03 INVERT:150a INCR_WRAP:8507 DECR_WRAP:8508 VENDOR:1f00 RENDERER:1f01 VERSION:1f02 NEAREST:2600 LINEAR:2601
NEAREST_MIPMAP_NEAREST:2700 LINEAR_MIPMAP_NEAREST:2701 NEAREST_MIPMAP_LINEAR:2702 LINEAR_MIPMAP_LINEAR:2703
TEXTURE_MAG_FILTER:2800 TEXTURE_MIN_FILTER:2801 TEXTURE_WRAP_S:2802 TEXTURE_WRAP_T:2803 TEXTURE_2D:de1 TEXTURE:1702
TEXTURE_CUBE_MAP:8513 TEXTURE_BINDING_CUBE_MAP:8514 TEXTURE_CUBE_MAP_POSITIVE_X:8515 TEXTURE_CUBE_MAP_NEGATIVE_X:8516
TEXTURE_CUBE_MAP_POSITIVE_Y:8517 TEXTURE_CUBE_MAP_NEGATIVE_Y:8518 TEXTURE_CUBE_MAP_POSITIVE_Z:8519
TEXTURE_CUBE_MAP_NEGATIVE_Z:851a MAX_CUBE_MAP_TEXTURE_SIZE:851c ACTIVE_TEXTURE:84e0 REPEAT:2901 CLAMP_TO_EDGE:812f
MIRRORED_REPEAT:8370 FLOAT_VEC2:8b50 FLOAT_VEC3:8b51 FLOAT_VEC4:8b52 INT_VEC2:8b53 INT_VEC3:8b54 INT_VEC4:8b55 BOOL:8b56
BOOL_VEC2:8b57 BOOL_VEC3:8b58 BOOL_VEC4:8b59 FLOAT_MAT2:8b5a FLOAT_MAT3:8b5b FLOAT_MAT4:8b5c SAMPLER_2D:8b5e
SAMPLER_CUBE:8b60 VERTEX_ATTRIB_ARRAY_ENABLED:8622 VERTEX_ATTRIB_ARRAY_SIZE:8623 VERTEX_ATTRIB_ARRAY_STRIDE:8624
VERTEX_ATTRIB_ARRAY_TYPE:8625 VERTEX_ATTRIB_ARRAY_NORMALIZED:886a VERTEX_ATTRIB_ARRAY_POINTER:8645
VERTEX_ATTRIB_ARRAY_BUFFER_BINDING:889f IMPLEMENTATION_COLOR_READ_TYPE:8b9a IMPLEMENTATION_COLOR_READ_FORMAT:8b9b
COMPILE_STATUS:8b81 LOW_FLOAT:8df0 MEDIUM_FLOAT:8df1 HIGH_FLOAT:8df2 LOW_INT:8df3 MEDIUM_INT:8df4 HIGH_INT:8df5
FRAMEBUFFER:8d40 RENDERBUFFER:8d41 RGBA4:8056 RGB5_A1:8057 RGBA8:8058 RGB565:8d62 DEPTH_COMPONENT16:81a5
STENCIL_INDEX8:8d48 DEPTH_STENCIL:84f9 RENDERBUFFER_WIDTH:8d42 RENDERBUFFER_HEIGHT:8d43 RENDERBUFFER_INTERNAL_FORMAT:8d44
RENDERBUFFER_RED_SIZE:8d50 RENDERBUFFER_GREEN_SIZE:8d51 RENDERBUFFER_BLUE_SIZE:8d52 RENDERBUFFER_ALPHA_SIZE:8d53
RENDERBUFFER_DEPTH_SIZE:8d54 RENDERBUFFER_STENCIL_SIZE:8d55 FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE:8cd0
FRAMEBUFFER_ATTACHMENT_OBJECT_NAME:8cd1 FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL:8cd2
FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE:8cd3 COLOR_ATTACHMENT0:8ce0 DEPTH_ATTACHMENT:8d00 STENCIL_ATTACHMENT:8d20
DEPTH_STENCIL_ATTACHMENT:821a NONE:0 FRAMEBUFFER_COMPLETE:8cd5 FRAMEBUFFER_INCOMPLETE_ATTACHMENT:8cd6
FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT:8cd7 FRAMEBUFFER_INCOMPLETE_DIMENSIONS:8cd9 FRAMEBUFFER_UNSUPPORTED:8cdd
FRAMEBUFFER_BINDING:8ca6 RENDERBUFFER_BINDING:8ca7 MAX_RENDERBUFFER_SIZE:84e8 INVALID_FRAMEBUFFER_OPERATION:506
UNPACK_FLIP_Y_WEBGL:9240 UNPACK_PREMULTIPLY_ALPHA_WEBGL:9241 CONTEXT_LOST_WEBGL:9242
UNPACK_COLORSPACE_CONVERSION_WEBGL:9243 BROWSER_DEFAULT_WEBGL:9244`;

const gl2Names = `
READ_BUFFER:c02 UNPACK_ROW_LENGTH:cf2 UNPACK_SKIP_ROWS:cf3 UNPACK_SKIP_PIXELS:cf4 PACK_ROW_LENGTH:d02 PACK_SKIP_ROWS:d03
PACK_SKIP_PIXELS:d04 COLOR:1800 DEPTH:1801 STENCIL:1802 RED:1903 RGB8:8051 RGB10_A2:8059 TEXTURE_BINDING_3D:806a
UNPACK_SKIP_IMAGES:806d UNPACK_IMAGE_HEIGHT:806e TEXTURE_3D:806f TEXTURE_WRAP_R:8072 MAX_3D_TEXTURE_SIZE:8073
UNSIGNED_INT_2_10_10_10_REV:8368 MAX_ELEMENTS_VERTICES:80e8 MAX_ELEMENTS_INDICES:80e9 TEXTURE_MIN_LOD:813a
TEXTURE_MAX_LOD:813b TEXTURE_BASE_LEVEL:813c TEXTURE_MAX_LEVEL:813d MIN:8007 MAX:8008 DEPTH_COMPONENT24:81a6
MAX_TEXTURE_LOD_BIAS:84fd TEXTURE_COMPARE_MODE:884c TEXTURE_COMPARE_FUNC:884d CURRENT_QUERY:8865 QUERY_RESULT:8866
QUERY_RESULT_AVAILABLE:8867 STREAM_READ:88e1 STREAM_COPY:88e2 STATIC_READ:88e5 STATIC_COPY:88e6 DYNAMIC_READ:88e9
DYNAMIC_COPY:88ea MAX_DRAW_BUFFERS:8824 DRAW_BUFFER0:8825 MAX_FRAGMENT_UNIFORM_COMPONENTS:8b49
MAX_VERTEX_UNIFORM_COMPONENTS:8b4a SAMPLER_3D:8b5f SAMPLER_2D_SHADOW:8b62 FRAGMENT_SHADER_DERIVATIVE_HINT:8b8b
PIXEL_PACK_BUFFER:88eb PIXEL_UNPACK_BUFFER:88ec PIXEL_PACK_BUFFER_BINDING:88ed PIXEL_UNPACK_BUFFER_BINDING:88ef
FLOAT_MAT2x3:8b65 FLOAT_MAT2x4:8b66 FLOAT_MAT3x2:8b67 FLOAT_MAT3x4:8b68 FLOAT_MAT4x2:8b69 FLOAT_MAT4x3:8b6a SRGB:8c40
SRGB8:8c41 SRGB8_ALPHA8:8c43 COMPARE_REF_TO_TEXTURE:884e RGBA32F:8814 RGB32F:8815 RGBA16F:881a RGB16F:881b
VERTEX_ATTRIB_ARRAY_INTEGER:88fd MAX_ARRAY_TEXTURE_LAYERS:88ff MIN_PROGRAM_TEXEL_OFFSET:8904 MAX_PROGRAM_TEXEL_OFFSET:8905
MAX_VARYING_COMPONENTS:8b4b TEXTURE_2D_ARRAY:8c1a TEXTURE_BINDING_2D_ARRAY:8c1d R11F_G11F_B10F:8c3a
UNSIGNED_INT_10F_11F_11F_REV:8c3b RGB9_E5:8c3d UNSIGNED_INT_5_9_9_9_REV:8c3e TRANSFORM_FEEDBACK_BUFFER_MODE:8c7f
MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS:8c80 TRANSFORM_FEEDBACK_VARYINGS:8c83 TRANSFORM_FEEDBACK_BUFFER_START:8c84
TRANSFORM_FEEDBACK_BUFFER_SIZE:8c85 TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN:8c88 RASTERIZER_DISCARD:8c89
MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS:8c8a MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS:8c8b INTERLEAVED_ATTRIBS:8c8c
SEPARATE_ATTRIBS:8c8d TRANSFORM_FEEDBACK_BUFFER:8c8e TRANSFORM_FEEDBACK_BUFFER_BINDING:8c8f RGBA32UI:8d70 RGB32UI:8d71
RGBA16UI:8d76 RGB16UI:8d77 RGBA8UI:8d7c RGB8UI:8d7d RGBA32I:8d82 RGB32I:8d83 RGBA16I:8d88 RGB16I:8d89 RGBA8I:8d8e
RGB8I:8d8f RED_INTEGER:8d94 RGB_INTEGER:8d98 RGBA_INTEGER:8d99 SAMPLER_2D_ARRAY:8dc1 SAMPLER_2D_ARRAY_SHADOW:8dc4
SAMPLER_CUBE_SHADOW:8dc5 UNSIGNED_INT_VEC2:8dc6 UNSIGNED_INT_VEC3:8dc7 UNSIGNED_INT_VEC4:8dc8 INT_SAMPLER_2D:8dca
INT_SAMPLER_3D:8dcb INT_SAMPLER_CUBE:8dcc INT_SAMPLER_2D_ARRAY:8dcf UNSIGNED_INT_SAMPLER_2D:8dd2
UNSIGNED_INT_SAMPLER_3D:8dd3 UNSIGNED_INT_SAMPLER_CUBE:8dd4 UNSIGNED_INT_SAMPLER_2D_ARRAY:8dd7 DEPTH_COMPONENT32F:8cac
DEPTH32F_STENCIL8:8cad FLOAT_32_UNSIGNED_INT_24_8_REV:8dad FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING:8210
FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE:8211 FRAMEBUFFER_ATTACHMENT_RED_SIZE:8212 FRAMEBUFFER_ATTACHMENT_GREEN_SIZE:8213
FRAMEBUFFER_ATTACHMENT_BLUE_SIZE:8214 FRAMEBUFFER_ATTACHMENT_ALPHA_SIZE:8215 FRAMEBUFFER_ATTACHMENT_DEPTH_SIZE:8216
FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE:8217 FRAMEBUFFER_DEFAULT:8218 UNSIGNED_INT_24_8:84fa DEPTH24_STENCIL8:88f0
UNSIGNED_NORMALIZED:8c17 DRAW_FRAMEBUFFER_BINDING:8ca6 READ_FRAMEBUFFER:8ca8 DRAW_FRAMEBUFFER:8ca9
READ_FRAMEBUFFER_BINDING:8caa RENDERBUFFER_SAMPLES:8cab FRAMEBUFFER_ATTACHMENT_TEXTURE_LAYER:8cd4 MAX_COLOR_ATTACHMENTS:8cdf
FRAMEBUFFER_INCOMPLETE_MULTISAMPLE:8d56 MAX_SAMPLES:8d57 HALF_FLOAT:140b RG:8227 RG_INTEGER:8228 R8:8229 RG8:822b
R16F:822d R32F:822e RG16F:822f RG32F:8230 R8I:8231 R8UI:8232 R16I:8233 R16UI:8234 R32I:8235 R32UI:8236 RG8I:8237
RG8UI:8238 RG16I:8239 RG16UI:823a RG32I:823b RG32UI:823c VERTEX_ARRAY_BINDING:85b5 R8_SNORM:8f94 RG8_SNORM:8f95
RGB8_SNORM:8f96 RGBA8_SNORM:8f97 SIGNED_NORMALIZED:8f9c COPY_READ_BUFFER:8f36 COPY_WRITE_BUFFER:8f37
COPY_READ_BUFFER_BINDING:8f36 COPY_WRITE_BUFFER_BINDING:8f37 UNIFORM_BUFFER:8a11 UNIFORM_BUFFER_BINDING:8a28
UNIFORM_BUFFER_START:8a29 UNIFORM_BUFFER_SIZE:8a2a MAX_VERTEX_UNIFORM_BLOCKS:8a2b MAX_FRAGMENT_UNIFORM_BLOCKS:8a2d
MAX_COMBINED_UNIFORM_BLOCKS:8a2e MAX_UNIFORM_BUFFER_BINDINGS:8a2f MAX_UNIFORM_BLOCK_SIZE:8a30
MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS:8a31 MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS:8a33
UNIFORM_BUFFER_OFFSET_ALIGNMENT:8a34 ACTIVE_UNIFORM_BLOCKS:8a36 UNIFORM_TYPE:8a37 UNIFORM_SIZE:8a38
UNIFORM_BLOCK_INDEX:8a3a UNIFORM_OFFSET:8a3b UNIFORM_ARRAY_STRIDE:8a3c UNIFORM_MATRIX_STRIDE:8a3d UNIFORM_IS_ROW_MAJOR:8a3e
UNIFORM_BLOCK_BINDING:8a3f UNIFORM_BLOCK_DATA_SIZE:8a40 UNIFORM_BLOCK_ACTIVE_UNIFORMS:8a42
UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES:8a43 UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER:8a44
UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER:8a46 INVALID_INDEX:ffffffff MAX_VERTEX_OUTPUT_COMPONENTS:9122
MAX_FRAGMENT_INPUT_COMPONENTS:9125 MAX_SERVER_WAIT_TIMEOUT:9111 OBJECT_TYPE:9112 SYNC_CONDITION:9113 SYNC_STATUS:9114
SYNC_FLAGS:9115 SYNC_FENCE:9116 SYNC_GPU_COMMANDS_COMPLETE:9117 UNSIGNALED:9118 SIGNALED:9119 ALREADY_SIGNALED:911a
TIMEOUT_EXPIRED:911b CONDITION_SATISFIED:911c WAIT_FAILED:911d SYNC_FLUSH_COMMANDS_BIT:1 TIMEOUT_IGNORED:-1 VERTEX_ATTRIB_ARRAY_DIVISOR:88fe
ANY_SAMPLES_PASSED:8c2f ANY_SAMPLES_PASSED_CONSERVATIVE:8d6a SAMPLER_BINDING:8919 RGB10_A2UI:906f
INT_2_10_10_10_REV:8d9f TRANSFORM_FEEDBACK:8e22 TRANSFORM_FEEDBACK_PAUSED:8e23 TRANSFORM_FEEDBACK_ACTIVE:8e24
TRANSFORM_FEEDBACK_BINDING:8e25 TEXTURE_IMMUTABLE_FORMAT:912f MAX_ELEMENT_INDEX:8d6b TEXTURE_IMMUTABLE_LEVELS:82df
MAX_CLIENT_WAIT_TIMEOUT_WEBGL:9247`;

const glIndex = Object.fromEntries(native.glCalls().map((name, idx) => [name, idx]));
const glTakes = native.glTakes();
const noBytes = new Uint8Array(0);

const glConstants = (text) => text.trim().split(/\s+/).map((pair) => {
    const [name, value] = pair.split(':');

    return [name, parseInt(value, 16)];
});

const glKnown = [glNames, glNames + gl2Names].map((text) => new Set(glConstants(text).map(([, value]) => value)));

class WebGLObject {
    constructor(gl, id) {
        if(!gl) {
            throw new TypeError('Illegal constructor');
        }

        keep(this, '__gl', gl);
        keep(this, '__id', id);
    }
}

const glKinds = {
    B: 'WebGLBuffer', F: 'WebGLFramebuffer', P: 'WebGLProgram', Q: 'WebGLQuery', R: 'WebGLRenderbuffer', L: 'WebGLSampler',
    S: 'WebGLShader', T: 'WebGLTexture', X: 'WebGLTransformFeedback', V: 'WebGLVertexArrayObject', Y: 'WebGLSync'
};
const glClasses = Object.fromEntries(Object.entries(glKinds).map(([kind, name]) => [kind, { [name]: class extends WebGLObject {} }[name]]));

class WebGLUniformLocation {
    constructor(program, place, info) { Object.assign(keep(this, '__at', {}), { program, place, info }); }
}

class WebGLActiveInfo {
    constructor(name, size, type) { Object.assign(this, { name, size, type }); }
}

class WebGLShaderPrecisionFormat {
    constructor(rangeMin, rangeMax, precision) { Object.assign(this, { rangeMin, rangeMax, precision }); }
}

class WebGLContextEvent extends Event {
    constructor(type, init = {}) {
        super(type, init);
        keep(this, 'statusMessage', init.statusMessage ?? '');
    }
}

const glBindings = {
    0x8894: 'B', 0x8895: 'B', 0x88ed: 'B', 0x88ef: 'B', 0x8f36: 'B', 0x8f37: 'B', 0x8a28: 'B', 0x8c8f: 'B', 0x8b8d: 'P', 0x8069: 'T',
    0x8514: 'T', 0x806a: 'T', 0x8c1d: 'T', 0x8ca6: 'F', 0x8caa: 'F', 0x8ca7: 'R', 0x85b5: 'V', 0x8919: 'L', 0x8e25: 'X'
};
const glSwitches = new Set(['colorMask', 'depthMask']);
const glAskable = {
    getTexParameter: [0x2800, 0x2801, 0x2802, 0x2803, 0x8072, 0x813a, 0x813b, 0x813c, 0x813d, 0x884c, 0x884d, 0x82df, 0x912f, 0x84fe],
    getBufferParameter: [0x8764, 0x8765],
    getRenderbufferParameter: [0x8d42, 0x8d43, 0x8d44, 0x8d50, 0x8d51, 0x8d52, 0x8d53, 0x8d54, 0x8d55, 0x8cab]
};
const glFlags = new Set([
    0x0b44, 0x0be2, 0x0bd0, 0x0b90, 0x0b71, 0x0c11, 0x8037, 0x809e, 0x80a0, 0x0b72, 0x80ab, 0x8c89, 0x8e23, 0x8e24
]);
const glFloats = {
    0x0b21: 1, 0x0b73: 1, 0x2a00: 1, 0x8038: 1, 0x80aa: 1, 0x84fd: 1, 0x84ff: 1, 0x846d: 2, 0x846e: 2, 0x0b70: 2, 0x8005: 4, 0x0c22: 4
};
const glLists = { 0x0ba2: 4, 0x0c10: 4, 0x0d3a: 2 };
const glUnsigned = new Set([0x0b93, 0x0b98, 0x8ca4, 0x8ca5, 0x8d6b, 0x8a30, 0x9111]);

const uniformShapes = {
    0x1406: [0, 1], 0x8b50: [0, 2], 0x8b51: [0, 3], 0x8b52: [0, 4], 0x1404: [1, 1], 0x8b53: [1, 2], 0x8b54: [1, 3], 0x8b55: [1, 4],
    0x8b56: [3, 1], 0x8b57: [3, 2], 0x8b58: [3, 3], 0x8b59: [3, 4], 0x8b5a: [0, 4], 0x8b5b: [0, 9], 0x8b5c: [0, 16], 0x1405: [2, 1],
    0x8dc6: [2, 2], 0x8dc7: [2, 3], 0x8dc8: [2, 4], 0x8b65: [0, 6], 0x8b66: [0, 8], 0x8b67: [0, 6], 0x8b68: [0, 12], 0x8b69: [0, 8],
    0x8b6a: [0, 12]
};
const uniformArrays = [Float32Array, Int32Array, Uint32Array, Int32Array];

const compressedFamilies = {
    WEBGL_compressed_texture_s3tc: ['GL_EXT_texture_compression_s3tc', { COMPRESSED_RGB_S3TC_DXT1_EXT: 0x83f0, COMPRESSED_RGBA_S3TC_DXT1_EXT: 0x83f1, COMPRESSED_RGBA_S3TC_DXT3_EXT: 0x83f2, COMPRESSED_RGBA_S3TC_DXT5_EXT: 0x83f3 }],
    WEBGL_compressed_texture_s3tc_srgb: ['GL_EXT_texture_compression_s3tc_srgb', { COMPRESSED_SRGB_S3TC_DXT1_EXT: 0x8c4c, COMPRESSED_SRGB_ALPHA_S3TC_DXT1_EXT: 0x8c4d, COMPRESSED_SRGB_ALPHA_S3TC_DXT3_EXT: 0x8c4e, COMPRESSED_SRGB_ALPHA_S3TC_DXT5_EXT: 0x8c4f }],
    EXT_texture_compression_rgtc: ['GL_EXT_texture_compression_rgtc', { COMPRESSED_RED_RGTC1_EXT: 0x8dbb, COMPRESSED_SIGNED_RED_RGTC1_EXT: 0x8dbc, COMPRESSED_RED_GREEN_RGTC2_EXT: 0x8dbd, COMPRESSED_SIGNED_RED_GREEN_RGTC2_EXT: 0x8dbe }],
    EXT_texture_compression_bptc: ['GL_EXT_texture_compression_bptc', { COMPRESSED_RGBA_BPTC_UNORM_EXT: 0x8e8c, COMPRESSED_SRGB_ALPHA_BPTC_UNORM_EXT: 0x8e8d, COMPRESSED_RGB_BPTC_SIGNED_FLOAT_EXT: 0x8e8e, COMPRESSED_RGB_BPTC_UNSIGNED_FLOAT_EXT: 0x8e8f }]
};

const renamed = (gl, names) => Object.fromEntries(names.map(([name, own]) => [name, (...args) => gl[own](...args)]));

const glExtras = {
    EXT_texture_filter_anisotropic: ['GL_EXT_texture_filter_anisotropic', 0, () => ({ TEXTURE_MAX_ANISOTROPY_EXT: 0x84fe, MAX_TEXTURE_MAX_ANISOTROPY_EXT: 0x84ff })],
    OES_texture_float_linear: ['GL_OES_texture_float_linear', 0, () => ({})],
    EXT_float_blend: ['GL_EXT_float_blend', 0, () => ({})],
    EXT_color_buffer_half_float: ['GL_EXT_color_buffer_half_float', 0, () => ({ RGBA16F_EXT: 0x881a, RGB16F_EXT: 0x881b, FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE_EXT: 0x8211, UNSIGNED_NORMALIZED_EXT: 0x8c17 })],
    EXT_color_buffer_float: ['GL_EXT_color_buffer_float', 2, () => ({})],
    WEBGL_color_buffer_float: ['GL_EXT_color_buffer_float', 1, () => ({ RGBA32F_EXT: 0x8814, FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE_EXT: 0x8211, UNSIGNED_NORMALIZED_EXT: 0x8c17 })],
    OES_texture_float: ['', 1, () => ({})],
    OES_texture_half_float: ['', 1, () => ({ HALF_FLOAT_OES: 0x8d61 })],
    OES_texture_half_float_linear: ['', 1, () => ({})],
    OES_element_index_uint: ['', 1, () => ({})],
    OES_standard_derivatives: ['GL_OES_standard_derivatives', 1, () => ({ FRAGMENT_SHADER_DERIVATIVE_HINT_OES: 0x8b8b })],
    EXT_frag_depth: ['GL_EXT_frag_depth', 1, () => ({})],
    EXT_shader_texture_lod: ['GL_EXT_shader_texture_lod', 1, () => ({})],
    EXT_blend_minmax: ['', 1, () => ({ MIN_EXT: 0x8007, MAX_EXT: 0x8008 })],
    EXT_sRGB: ['', 1, () => ({ SRGB_EXT: 0x8c40, SRGB_ALPHA_EXT: 0x8c42, SRGB8_ALPHA8_EXT: 0x8c43, FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING_EXT: 0x8210 })],
    WEBGL_depth_texture: ['', 1, () => ({ UNSIGNED_INT_24_8_WEBGL: 0x84fa })],
    WEBGL_draw_buffers: ['', 1, (gl) => {
        const names = Array.from({ length: 16 }, (_, idx) => [[`COLOR_ATTACHMENT${idx}_WEBGL`, 0x8ce0 + idx], [`DRAW_BUFFER${idx}_WEBGL`, 0x8825 + idx]]).flat();

        return { ...Object.fromEntries(names), MAX_COLOR_ATTACHMENTS_WEBGL: 0x8cdf, MAX_DRAW_BUFFERS_WEBGL: 0x8824, ...renamed(gl, [['drawBuffersWEBGL', '__drawBuffers']]) };
    }],
    ANGLE_instanced_arrays: ['', 1, (gl) => ({
        VERTEX_ATTRIB_ARRAY_DIVISOR_ANGLE: 0x88fe,
        ...renamed(gl, [
            ['drawArraysInstancedANGLE', '__drawArraysInstanced'], ['drawElementsInstancedANGLE', '__drawElementsInstanced'],
            ['vertexAttribDivisorANGLE', '__vertexAttribDivisor']
        ])
    })],
    OES_vertex_array_object: ['', 1, (gl) => ({
        VERTEX_ARRAY_BINDING_OES: 0x85b5,
        ...renamed(gl, [
            ['createVertexArrayOES', '__createVertexArray'], ['deleteVertexArrayOES', '__deleteVertexArray'],
            ['isVertexArrayOES', '__isVertexArray'], ['bindVertexArrayOES', '__bindVertexArray']
        ])
    })],
    WEBGL_debug_renderer_info: ['', 0, () => ({ UNMASKED_VENDOR_WEBGL: 0x9245, UNMASKED_RENDERER_WEBGL: 0x9246 })],
    WEBGL_lose_context: ['', 0, (gl) => ({ loseContext() { gl.__lose(true); }, restoreContext() { gl.__find(); } })]
};

for(const [name, [needed, members]] of Object.entries(compressedFamilies)) {
    glExtras[name] = [needed, 0, () => members];
}

function glPrefer(bytes) {
    return ArrayBuffer.isView(bytes) ? new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength) : new Uint8Array(bytes);
}

function glPart(view, start = 0, length = 0) {
    if(!start && !length) {
        return glPrefer(view);
    }

    if(start + length > view.length || start < 0) {
        return null;
    }

    const unit = view.BYTES_PER_ELEMENT || 1;

    return new Uint8Array(view.buffer, view.byteOffset + start * unit, (length || view.length - start) * unit);
}

const isPicture = (value) => value && typeof value === 'object' && !ArrayBuffer.isView(value);

class WebGLRenderingContext {
    constructor(canvas, options, version, opened) {
        keep(this, 'canvas', canvas);
        keep(this, '__id', canvas.__id);
        keep(this, '__options', options);
        keep(this, '__version', version);
        keep(this, '__extensions', new Set(opened.extensions.split(' ').filter(Boolean)));
        keep(this, '__objects', new Map());
        keep(this, '__last', 0);
        keep(this, '__given', {});
        keep(this, '__faults', []);
        keep(this, '__store', new Map([[0x0cf5, 4], [0x0d05, 4]]));
        keep(this, '__lost', false);
    }

    get drawingBufferWidth() { return Math.max(1, Math.min(8192, this.canvas.width)); }
    get drawingBufferHeight() { return Math.max(1, Math.min(8192, this.canvas.height)); }
    get drawingBufferColorSpace() { return 'srgb'; }
    set drawingBufferColorSpace(value) {}
    get unpackColorSpace() { return 'srgb'; }
    set unpackColorSpace(value) {}

    __call(name, numbers) { native.glCall(this.__id, glIndex[name], numbers); }

    __send(name, numbers, bytes) {
        if(!bytes) {
            this.__fail(0x0501);
            return;
        }

        native.glSend(this.__id, glIndex[name], numbers, bytes);
    }

    __ask(name, numbers = [], bytes = noBytes) {
        const reply = native.glAsk(this.__id, glIndex[name], numbers, bytes);
        if(!this.__lost && native.glIsLost(this.__id)) {
            this.__lose(false);
        }

        return reply;
    }

    __lose(isOwn) {
        if(this.__lost) {
            return;
        }

        keep(this, '__lost', true);
        const event = new WebGLContextEvent('webglcontextlost', { cancelable: true });
        setTimeout(() => {
            this.canvas.dispatchEvent(event);
            keep(this, '__may', isOwn && event.defaultPrevented);
        }, 0);
    }

    __find() {
        setTimeout(() => {
            if(!this.__may) {
                return;
            }

            keep(this, '__lost', false);
            this.canvas.dispatchEvent(new WebGLContextEvent('webglcontextrestored'));
        }, 0);
    }

    __fail(error) { this.__faults.push(error); }

    __idOf(value, name) {
        if(value === null || value === undefined) {
            return 0;
        }

        if(!(value instanceof WebGLObject)) {
            throw new TypeError(`${name} was given something that isn't a WebGL object.`);
        }

        if(value.__gl !== this) {
            this.__fail(0x0502);
            return -1;
        }

        return value.__id;
    }

    __numbers(name, takes, args) {
        const out = [];
        for(let i = 0; i < takes.length; i++) {
            const kind = takes[i];
            const value = args[i];
            if(kind === 'U') {
                out.push(this.__placeOf(value));
                continue;
            }

            if(glKinds[kind]) {
                out.push(this.__idOf(value, name));
                continue;
            }

            const amount = glSwitches.has(name) ? +!!value : +value;
            out.push(kind === 'n' ? amount : Math.trunc(amount) || 0);
        }

        return out;
    }

    __placeOf(location) {
        if(location && location.__at.program !== this.__program) {
            this.__fail(0x0502);
            return -1;
        }

        return location ? location.__at.place : -1;
    }

    __list(call, location, numbers, list, Kind, start, length, unit) {
        const place = this.__placeOf(location);
        if(place < 0) {
            return;
        }

        if(typeof list !== 'object' || !list) {
            throw new TypeError('A uniform list must be an array.');
        }

        const values = glPart(list instanceof Kind ? list : new Kind(list), start, length);
        this.__send(call, [place, ...numbers], values?.length && values.length % (unit * 4) === 0 ? values : null);
    }

    useProgram(program) {
        const id = this.__idOf(program, 'useProgram');
        if(id >= 0) {
            keep(this, '__program', program);
            this.__call('useProgram', [id]);
        }
    }

    __make(kind, name, extra = []) {
        if(this.__lost) {
            return null;
        }

        const object = new glClasses[kind](this, ++this.__last);
        this.__objects.set(object.__id, object);
        this.__call(name, [object.__id, ...extra]);

        return object;
    }

    __made(object, more) { return object && Object.assign(object, { __used: true, ...more }); }
    __objectOf(id) {
        const found = this.__objects.get(id) ?? null;

        return found instanceof WeakRef ? found.deref() ?? null : found;
    }

    __drop(name, object) {
        const id = this.__idOf(object, name);
        if(id <= 0 || object.__gone) {
            return;
        }

        keep(object, '__gone', true);
        this.__objects.set(id, new WeakRef(object));
        this.__call(name, [id]);
    }

    __is(kind, object) { return object instanceof glClasses[kind] && object.__gl === this && !object.__gone && !!object.__used; }

    getContextAttributes() { return this.__lost ? null : { ...this.__options }; }
    isContextLost() {
        if(!this.__lost && native.glIsLost(this.__id)) {
            this.__lose(false);
        }

        return this.__lost;
    }

    getError() {
        if(this.__lost) {
            return this.__toldLost ? 0 : keep(this, '__toldLost', 0x9242);
        }

        return this.__faults.shift() ?? this.__ask('getError').numbers[0] ?? 0;
    }

    getSupportedExtensions() {
        const has = ([needed, version]) => (!needed || this.__extensions.has(needed)) && (!version || version === this.__version);

        return this.__lost ? null : Object.keys(glExtras).filter((name) => has(glExtras[name]));
    }

    getExtension(wanted) {
        const lower = String(wanted).toLowerCase();
        const name = this.getSupportedExtensions()?.find((known) => known.toLowerCase() === lower);
        if(!name) {
            return null;
        }

        this.__given[name] ??= glExtras[name][2](this);

        return this.__given[name];
    }

    getParameter(name) {
        if(this.__lost) {
            return null;
        }

        if(!glKnown[this.__version - 1].has(name) && !Object.values(this.__given).some((members) => Object.values(members).includes(name))) {
            this.__fail(0x0500);
            return null;
        }

        const text = {
            0x1f00: 'WebKit', 0x1f01: 'WebKit WebGL', 0x9245: 'Tarn', 0x9246: 'Tarn graphics',
            0x1f02: this.__version === 2 ? 'WebGL 2.0 (OpenGL ES 3.0 Tarn)' : 'WebGL 1.0 (OpenGL ES 2.0 Tarn)',
            0x8b8c: this.__version === 2 ? 'WebGL GLSL ES 3.00 (OpenGL ES GLSL ES 3.0 Tarn)' : 'WebGL GLSL ES 1.0 (OpenGL ES GLSL ES 1.0 Tarn)'
        }[name];
        if(text) {
            return text;
        }

        if(glBindings[name]) {
            return this.__objectOf(this.__ask('getBinding', [name, glBindings[name].charCodeAt(0), 0]).numbers[0]);
        }

        if(name === 0x9240 || name === 0x9241) {
            return !!this.__store.get(name);
        }

        if(name === 0x9243 || name === 0x9247) {
            return name === 0x9243 ? this.__store.get(name) ?? 0x9244 : 0;
        }

        if(name === 0x86a3) {
            return new Uint32Array(Object.keys(compressedFamilies).filter((family) => this.__given[family]).flatMap((family) => Object.values(compressedFamilies[family][1])));
        }

        return this.__limit(name);
    }

    __limit(name) {
        if(glFlags.has(name)) {
            return !!this.__ask('getNumbers', [name, 2, 1]).numbers[0];
        }

        if(name === 0x0c23) {
            return this.__ask('getNumbers', [name, 2, 4]).numbers.map(Boolean);
        }

        if(glFloats[name]) {
            const { numbers } = this.__ask('getNumbers', [name, 1, glFloats[name]]);

            return glFloats[name] === 1 ? numbers[0] : new Float32Array(numbers);
        }

        if(glLists[name]) {
            return new Int32Array(this.__ask('getNumbers', [name, 0, glLists[name]]).numbers);
        }

        const value = this.__ask('getNumbers', [name, 0, 1]).numbers[0] ?? null;
        if((name === 0x0c02 || name === 0x8825) && value === 0x8ce0 && !this.getParameter(name === 0x0c02 ? 0x8caa : 0x8ca6)) {
            return 0x0405;
        }

        return glUnsigned.has(name) ? value >>> 0 : value;
    }

    isEnabled(name) { return !!this.__ask('isEnabled', [name]).numbers[0]; }
    checkFramebufferStatus(target) { return this.__lost ? 0x8cdd : this.__ask('checkFramebufferStatus', [target]).numbers[0]; }

    createShader(kind) {
        if(kind !== 0x8b30 && kind !== 0x8b31) {
            this.__fail(0x0500);
            return null;
        }

        return this.__made(this.__make('S', 'createShader', [kind]), { __kind: kind });
    }

    createProgram() { return this.__made(this.__make('P', 'createProgram'), { __shaders: [] }); }

    shaderSource(shader, text) {
        keep(shader, '__source', String(text));
        this.__send('shaderSource', [this.__idOf(shader, 'shaderSource')], new TextEncoder().encode(shader.__source));
    }

    getShaderSource(shader) { return shader.__source ?? ''; }

    compileShader(shader) {
        keep(shader, '__state', null);
        this.__call('compileShader', [this.__idOf(shader, 'compileShader')]);
    }

    __shaderState(shader) { return shader.__state || keep(shader, '__state', this.__ask('getShader', [this.__idOf(shader, 'getShader')])); }
    getShaderInfoLog(shader) { return this.__shaderState(shader).text; }

    getShaderParameter(shader, name) {
        const { numbers } = name === 0x8b81 ? this.__shaderState(shader) : { numbers: [] };

        return { 0x8b81: !!numbers[0], 0x8b4f: shader.__kind, 0x8b80: !!shader.__gone }[name] ?? null;
    }

    getShaderPrecisionFormat(shader, kind) { return new WebGLShaderPrecisionFormat(...this.__ask('getShaderPrecisionFormat', [shader, kind]).numbers); }

    attachShader(program, shader) {
        const ids = [this.__idOf(program, 'attachShader'), this.__idOf(shader, 'attachShader')];
        if(program.__shaders.some((known) => known.__kind === shader.__kind)) {
            this.__fail(0x0502);
            return;
        }

        program.__shaders.push(shader);
        this.__call('attachShader', ids);
    }

    detachShader(program, shader) {
        program.__shaders = program.__shaders.filter((known) => known !== shader);
        if(!shader.__gone) {
            this.__call('detachShader', [this.__idOf(program, 'detachShader'), shader.__id]);
        }
    }

    getAttachedShaders(program) { return [...program.__shaders]; }

    linkProgram(program) {
        keep(program, '__info', null);
        this.__call('linkProgram', [this.__idOf(program, 'linkProgram')]);
    }

    validateProgram(program) {
        this.__call('validateProgram', [this.__idOf(program, 'validateProgram')]);
        keep(program, '__info', null);
    }

    bindAttribLocation(program, index, name) {
        this.__send('bindAttribLocation', [this.__idOf(program, 'bindAttribLocation'), index], new TextEncoder().encode(name));
    }

    __infoOf(program) {
        if(program.__info) {
            return program.__info;
        }

        const reply = this.__ask('describeProgram', [this.__idOf(program, 'getProgramParameter')]);
        const info = JSON.parse(reply.text || '{"state":[0,0,0,0,0],"uniforms":[],"attributes":[],"blocks":[]}');
        info.log = new TextDecoder().decode(reply.bytes);
        info.places = new Map();
        for(const uniform of info.uniforms) {
            const [name, , , places] = uniform;
            const base = name.replace(/\[0\]$/, '');
            info.places.set(name, [places[0], uniform]);
            info.places.set(base, [places[0], uniform]);
            places.forEach((place, idx) => base !== name && info.places.set(`${base}[${idx}]`, [place, uniform]));
        }

        return keep(program, '__info', info);
    }

    getProgramInfoLog(program) { return this.__infoOf(program).log; }

    getProgramParameter(program, name) {
        if(name === 0x8b80) {
            return !!program.__gone;
        }

        if(name === 0x8b85) {
            return program.__shaders.length;
        }

        const { state, uniforms, attributes, blocks } = this.__infoOf(program);

        return { 0x8b82: !!state[0], 0x8b83: !!state[1], 0x8b86: uniforms.length, 0x8b89: attributes.length, 0x8a36: blocks.length, 0x8c83: state[3], 0x8c7f: state[4] }[name] ?? null;
    }

    getActiveUniform(program, index) { return this.__active(this.__infoOf(program).uniforms, index); }
    getActiveAttrib(program, index) { return this.__active(this.__infoOf(program).attributes, index); }

    __active(list, index) {
        if(!list[index]) {
            this.__fail(0x0501);
            return null;
        }

        return new WebGLActiveInfo(...list[index]);
    }

    getUniformLocation(program, name) {
        const found = this.__infoOf(program).places.get(String(name));

        return found && found[0] >= 0 ? new WebGLUniformLocation(program, found[0], found[1]) : null;
    }

    getAttribLocation(program, name) { return this.__infoOf(program).attributes.find(([known]) => known === name)?.[3] ?? -1; }

    getUniform(program, location) {
        const kind = location.__at.info[2];
        const [family, count] = uniformShapes[kind] || [1, 1];
        const { numbers } = this.__ask('getUniform', [this.__idOf(program, 'getUniform'), location.__at.place, family === 3 ? 1 : family, count]);
        if(count === 1) {
            return family === 3 ? !!numbers[0] : numbers[0];
        }

        return family === 3 ? numbers.map(Boolean) : new uniformArrays[family](numbers);
    }

    bindBuffer(target, buffer) { this.__bind('bindBuffer', [target], buffer); }
    bindFramebuffer(target, frame) { this.__bind('bindFramebuffer', [target], frame); }
    bindRenderbuffer(target, buffer) { this.__bind('bindRenderbuffer', [target], buffer); }
    bindTexture(target, texture) { this.__bind('bindTexture', [target], texture); }

    __bind(name, before, object, after = []) {
        const id = this.__idOf(object, name);
        if(id < 0 || object?.__gone) {
            this.__fail(0x0502);
            return;
        }

        if(object) {
            keep(object, '__used', true);
        }

        this.__call(name, [...before, id, ...after]);
    }

    bufferData(target, data, usage, start, length) {
        if(typeof data === 'number') {
            this.__call('bufferSize', [target, data, usage]);
            return;
        }

        if(!data) {
            this.__fail(0x0501);
            return;
        }

        this.__send('bufferData', [target, usage], glPart(data, start, length));
    }

    bufferSubData(target, offset, data, start, length) { this.__send('bufferSubData', [target, offset], glPart(data, start, length)); }

    pixelStorei(name, value) {
        this.__store.set(name, Number(value));
        if(name < 0x9240) {
            this.__call('pixelStorei', [name, value]);
        }
    }

    __bare(run) {
        const held = [...this.__store].filter(([name, value]) => (name >= 0x0cf2 && name <= 0x0cf5 || name === 0x806d || name === 0x806e) && value !== (name === 0x0cf5 ? 1 : 0));
        held.forEach(([name]) => this.__call('pixelStorei', [name, name === 0x0cf5 ? 1 : 0]));
        run();
        held.forEach(([name, value]) => this.__call('pixelStorei', [name, value]));
    }

    __texture(name, args, sizeAt, count) {
        const isShort = args.length <= sizeAt + 3 && isPicture(args[args.length - 1]);
        const numbers = isShort
            ? [...args.slice(0, sizeAt), ...new Array(count - sizeAt - 2).fill(0), args[sizeAt], args[sizeAt + 1]]
            : args.slice(0, count);
        if(isShort && name.endsWith('3D')) {
            numbers[sizeAt + 2] = 1;
        }

        const source = isShort ? args[args.length - 1] : args[count];
        const clean = numbers.map((number) => Math.trunc(+number) || 0);
        if(typeof source === 'number') {
            this.__call(`${name}From`, [...clean, source]);
            return;
        }

        if(isPicture(source) && !isA(source, ImageData)) {
            this.__picture(name, clean, source);
            return;
        }

        if(isA(source, ImageData) && isShort) {
            [clean[sizeAt], clean[sizeAt + 1]] = [source.width, source.height];
        }

        const bytes = source ? glPart(source.data ?? source, args[count + 1]) : noBytes;
        if(!bytes) {
            this.__fail(0x0502);
            return;
        }

        this.__upload(name, clean, bytes, sizeAt, isA(source, ImageData));
    }

    __upload(name, numbers, bytes, sizeAt, isPlain) {
        const [flips, multiplies] = [this.__store.get(0x9240), this.__store.get(0x9241)];
        const size = [numbers[sizeAt], numbers[sizeAt + 1]];
        const [format, kind] = numbers.slice(-2);
        if(isPlain && (format !== 0x1908 || kind !== 0x1401)) {
            const sheet = new OffscreenCanvas(...size);
            sheet.getContext('2d').putImageData(new ImageData(new Uint8ClampedArray(bytes), ...size), 0, 0);
            this.__picture(name, numbers, sheet);
            return;
        }

        const given = (key) => (isPlain ? 0 : this.__store.get(key) ?? 0);
        const stride = native.glStride(given(0x0cf2) || size[0], format, kind, given(0x0cf5) || 1);
        const isDeep = name.endsWith('3D');
        const rows = isDeep ? (given(0x806d) + numbers[sizeAt + 2] - 1) * (given(0x806e) || size[1]) : 0;
        const start = given(0x0cf3) * stride + native.glStride(given(0x0cf4), format, kind, 1);
        const wide = native.glStride(size[0], format, kind, 1);
        const needed = start + (rows + size[1] - 1) * stride + wide;
        if(!bytes.length || !flips && !multiplies) {
            const part = wide && needed > 0 ? bytes.subarray(0, needed) : bytes;
            this.__bareWhen(isPlain, () => this.__send(name, numbers, part));
            return;
        }

        if(bytes.length < needed) {
            this.__fail(0x0502);
            return;
        }

        const isMultiplied = !!multiplies && format === 0x1908 && kind === 0x1401;
        const turned = new Uint8Array(native.glTurn(bytes.subarray(start), stride, wide, size[1], !!flips, isMultiplied));
        this.__bare(() => this.__send(name, numbers, turned));
    }

    __bareWhen(isPlain, run) {
        if(isPlain) {
            this.__bare(run);
            return;
        }

        run();
    }

    __picture(name, numbers, source) {
        const id = pictureId(source);
        const [flips, multiplies] = [!!this.__store.get(0x9240), !!this.__store.get(0x9241)];
        let result = 0;
        this.__bare(() => { result = native.glPicture(this.__id, glIndex[name], numbers, id, flips, multiplies); });
        if(result === 2) {
            throw new DOMException('The picture comes from another site.', 'SecurityError');
        }

        if(result) {
            this.__fail(0x0501);
        }
    }

    texImage2D(...args) { this.__texture('texImage2D', args, 3, 8); }
    texSubImage2D(...args) { this.__texture('texSubImage2D', args, 4, 8); }

    compressedTexImage2D(target, level, format, width, height, border, data, start, length) {
        this.__send('compressedTexImage2D', [target, level, format, width, height, border], glPart(data, start, length));
    }

    compressedTexSubImage2D(target, level, x, y, width, height, format, data, start, length) {
        this.__send('compressedTexSubImage2D', [target, level, x, y, width, height, format], glPart(data, start, length));
    }

    readPixels(x, y, width, height, format, kind, target, start = 0) {
        const numbers = [x, y, width, height, format, kind];
        if(typeof target === 'number') {
            this.__call('readPixelsTo', [...numbers, target]);
            return;
        }

        if(!target) {
            this.__fail(0x0501);
            return;
        }

        const bytes = new Uint8Array(this.__ask('readPixels', numbers).bytes);
        const place = glPart(target, start);
        if(!place || bytes.length > place.length) {
            this.__fail(0x0502);
            return;
        }

        const [align, row, skipRows, skipPixels] = [[0x0d05, 4], [0x0d02, 0], [0x0d03, 0], [0x0d04, 0]].map(([key, usual]) => this.__store.get(key) ?? usual);
        const unit = native.glStride(1, format, kind, 1);
        const stride = native.glStride(row || width, format, kind, align);
        if(stride === width * unit && !skipRows && !skipPixels) {
            place.set(bytes);
            return;
        }

        for(let i = 0; i < height; i++) {
            const at = (skipRows + i) * stride + skipPixels * unit;
            place.set(bytes.subarray(at, at + width * unit), at);
        }
    }

    getTexParameter(target, name) { return this.__checked('getTexParameter', target, name); }
    getBufferParameter(target, name) { return this.__checked('getBufferParameter', target, name); }

    getRenderbufferParameter(target, name) {
        const value = this.__checked('getRenderbufferParameter', target, name);

        return this.__version === 1 && value === 0x88f0 ? 0x84f9 : value;
    }

    __checked(call, target, name) {
        if(!glAskable[call].includes(name)) {
            this.__fail(0x0500);
            return null;
        }

        return this.__plain(call, [target, name]);
    }

    __plain(call, numbers) {
        const isFloat = [0x84fe, 0x813a, 0x813b].includes(numbers[1]);
        const value = this.__ask(call, [...numbers, isFloat ? 1 : 0]).numbers[0] ?? null;

        return numbers[1] === 0x912f ? !!value : value;
    }

    getFramebufferAttachmentParameter(target, attachment, name) {
        const [value, isTexture] = this.__ask('getFramebufferAttachmentParameter', [target, attachment, name]).numbers;

        return name === 0x8cd1 && isTexture !== undefined ? this.__objectOf(value) : value ?? null;
    }

    getVertexAttrib(index, name) {
        const { numbers } = this.__ask('getVertexAttrib', [index, name]);
        if(name === 0x8626) {
            return new Float32Array(numbers);
        }

        if(name === 0x889f) {
            return this.__objectOf(numbers[0]);
        }

        return [0x8622, 0x886a, 0x88fd].includes(name) ? !!numbers[0] : numbers[0] ?? null;
    }

    getVertexAttribOffset(index, name) { return this.getVertexAttrib(index, name); }
    makeXRCompatible() { return Promise.resolve(); }

    __drawBuffers(list) { this.__send('drawBuffers', [], glPrefer(new Uint32Array(list))); }
}

class WebGL2RenderingContext {}

for(const [name, idx] of Object.entries(glIndex)) {
    const takes = glTakes[idx];
    const isPlain = !takes.includes('*') && !/^(create|delete|get|is|check|readPixels|clientWait|buffer|uniform(List|Matrix)|fence|tex.*(Image|From)|drawingBuffer)/.test(name);
    const run = isPlain && function(...args) { this.__call(name, this.__numbers(name, takes, args)); };
    const kind = takes[0];
    const makes = /^create/.test(name) && function() { return this.__make(kind, name); };
    const drops = /^delete/.test(name) && function(object) { this.__drop(name, object); };
    const method = run || makes || drops;
    if(method && !(name in WebGLRenderingContext.prototype)) {
        keep(WebGLRenderingContext.prototype, name, method);
    }
}

for(const [kind, name] of Object.entries(glKinds)) {
    const short = name.replace(/^WebGL|Object$/g, '');
    keep(WebGLRenderingContext.prototype, `is${short}`, function(object) { return this.__is(kind, object); });
}

for(const parts of [1, 2, 3, 4]) {
    for(const [idx, ending] of ['f', 'i', 'ui'].entries()) {
        const Kind = uniformArrays[idx];
        keep(WebGLRenderingContext.prototype, `uniform${parts}${ending}v`, function(location, list, start = 0, length = 0) {
            this.__list('uniformList', location, [parts, idx], list, Kind, start, length, parts);
        });
    }

    keep(WebGLRenderingContext.prototype, `vertexAttrib${parts}fv`, function(index, list) { this[`vertexAttrib${parts}f`](index, ...list); });
}

for(const shape of ['2', '3', '4', '2x3', '2x4', '3x2', '3x4', '4x2', '4x3']) {
    const [columns, rows = columns] = shape.split('x').map(Number);
    keep(WebGLRenderingContext.prototype, `uniformMatrix${shape}fv`, function(location, transpose, list, start = 0, length = 0) {
        this.__list('uniformMatrix', location, [columns, rows, transpose ? 1 : 0], list, Float32Array, start, length, columns * rows);
    });
}

const gl2Members = {
    texImage3D(...args) { this.__texture('texImage3D', args, 3, 9); },
    texSubImage3D(...args) { this.__texture('texSubImage3D', args, 5, 10); },

    compressedTexImage3D(target, level, format, width, height, depth, border, data, start, length) {
        this.__send('compressedTexImage3D', [target, level, format, width, height, depth, border], glPart(data, start, length));
    },

    compressedTexSubImage3D(target, level, x, y, z, width, height, depth, format, data, start, length) {
        this.__send('compressedTexSubImage3D', [target, level, x, y, z, width, height, depth, format], glPart(data, start, length));
    },

    drawBuffers(list) { this.__drawBuffers(list); },
    bindBufferBase(target, index, buffer) { this.__bind('bindBufferBase', [target, index], buffer); },
    bindBufferRange(target, index, buffer, offset, size) { this.__bind('bindBufferRange', [target, index], buffer, [offset, size]); },
    bindVertexArray(array) { this.__bind('bindVertexArray', [], array); },
    bindTransformFeedback(target, feedback) { this.__bind('bindTransformFeedback', [target], feedback); },
    bindSampler(unit, sampler) { this.__bind('bindSampler', [unit], sampler); },
    beginQuery(target, query) {
        this.__bind('beginQuery', [target], query);
        keep(this, '__asked', { ...this.__asked, [target]: query });
    },

    invalidateFramebuffer(target, list) { this.__send('invalidateFramebuffer', [target], glPrefer(new Uint32Array(list))); },

    invalidateSubFramebuffer(target, list, x, y, width, height) {
        this.__send('invalidateSubFramebuffer', [target, x, y, width, height], glPrefer(new Uint32Array(list)));
    },

    clearBufferfv(buffer, index, list, start) { this.__send('clearBufferList', [buffer, index, 0], glPart(new Float32Array(list), start)); },
    clearBufferiv(buffer, index, list, start) { this.__send('clearBufferList', [buffer, index, 1], glPart(new Int32Array(list), start)); },
    clearBufferuiv(buffer, index, list, start) { this.__send('clearBufferList', [buffer, index, 2], glPart(new Uint32Array(list), start)); },
    vertexAttribI4iv(index, list) { this.vertexAttribI4i(index, ...list); },
    vertexAttribI4uiv(index, list) { this.vertexAttribI4ui(index, ...list); },
    getFragDataLocation(program, name) { return this.__ask('getFragDataLocation', [program.__id], new TextEncoder().encode(name)).numbers[0]; },

    transformFeedbackVaryings(program, names, mode) {
        this.__send('transformFeedbackVaryings', [program.__id, mode], new TextEncoder().encode(names.join('\n')));
    },

    getTransformFeedbackVarying(program, index) {
        const { text, numbers } = this.__ask('getTransformFeedbackVarying', [program.__id, index]);

        return new WebGLActiveInfo(text, ...numbers);
    },

    getUniformBlockIndex(program, name) {
        const found = this.__infoOf(program).blocks.findIndex(([known]) => known === name);

        return found < 0 ? 0xffffffff : found;
    },

    getActiveUniformBlockName(program, index) { return this.__infoOf(program).blocks[index]?.[0] ?? null; },

    getActiveUniformBlockParameter(program, index, name) {
        const [, numbers, members] = this.__infoOf(program).blocks[index] || [];
        if(!numbers) {
            return null;
        }

        return { 0x8a3f: numbers[0], 0x8a40: numbers[1], 0x8a42: members.length, 0x8a43: new Uint32Array(members), 0x8a44: !!numbers[2], 0x8a46: !!numbers[3] }[name] ?? null;
    },

    uniformBlockBinding(program, index, place) {
        this.__call('uniformBlockBinding', [this.__idOf(program, 'uniformBlockBinding'), index, place]);
        const block = program.__info?.blocks[index];
        if(block) {
            block[1][0] = place;
        }
    },

    getUniformIndices(program, names) {
        const { uniforms } = this.__infoOf(program);

        return names.map((name) => uniforms.findIndex(([known]) => known === name || known === `${name}[0]`) >>> 0);
    },

    getActiveUniforms(program, indices, name) {
        const { uniforms } = this.__infoOf(program);

        return [...indices].map((index) => {
            const [, size, type, , details] = uniforms[index];

            return { 0x8a37: type, 0x8a38: size, 0x8a3a: details[0], 0x8a3b: details[1], 0x8a3c: details[2], 0x8a3d: details[3], 0x8a3e: !!details[4] }[name] ?? null;
        });
    },

    getQueryParameter(query, name) {
        const [value] = this.__ask('getQueryParameter', [query.__id, name]).numbers;

        return name === 0x8867 ? !!value : value;
    },

    getQuery(target, name) { return this.__asked?.[target] ?? null; },

    endQuery(target) {
        this.__call('endQuery', [target]);
        delete this.__asked?.[target];
    },

    getSamplerParameter(sampler, name) { return this.__plain('getSamplerParameter', [sampler.__id, name]); },
    getInternalformatParameter(target, format) { return new Int32Array(this.__ask('getInternalformatSamples', [target, format]).numbers); },

    getIndexedParameter(target, index) {
        const isBuffer = target === 0x8a28 || target === 0x8c8f;
        const [value] = this.__ask('getIndexedNumber', [target, index, isBuffer ? 1 : 0]).numbers;

        return isBuffer ? this.__objectOf(value) : value;
    },

    getBufferSubData(target, offset, view, start = 0, length = 0) {
        const place = glPart(view, start, length);
        place.set(new Uint8Array(this.__ask('getBufferSubData', [target, offset, place.length]).bytes).subarray(0, place.length));
    },

    fenceSync() { return this.__made(this.__make('Y', 'fenceSync')); },
    clientWaitSync(sync, flags) { return this.__ask('clientWaitSync', [sync.__id, flags, 0]).numbers[0]; },
    waitSync() {},

    getSyncParameter(sync, name) {
        const fixed = { 0x9112: 0x9116, 0x9113: 0x9117, 0x9115: 0 };

        return fixed[name] ?? this.__ask('getSyncStatus', [sync.__id]).numbers[0] ?? 0x9118;
    }
};

const secondOnly = /^(uniform\dui|uniformMatrix\dx|uniformBlock|vertexAttribI|vertexAttribDivisor|draw(Arrays|Elements)Instanced|drawRange|(create|delete|is|bind)(Query|Sampler|TransformFeedback|VertexArray|Sync)|blit|renderbufferStorageM|texStorage|(begin|end|pause|resume)|readBuffer|clearBuffer|copyBuffer|copyTexSubImage3D|framebufferTextureLayer|samplerParameter)/;

for(const name of Object.getOwnPropertyNames(WebGLRenderingContext.prototype)) {
    if(name === 'constructor') {
        continue;
    }

    const details = Object.getOwnPropertyDescriptor(WebGLRenderingContext.prototype, name);
    Object.defineProperty(WebGL2RenderingContext.prototype, name, details);
    if(secondOnly.test(name)) {
        delete WebGLRenderingContext.prototype[name];
        Object.defineProperty(WebGLRenderingContext.prototype, `__${name}`, { ...details, enumerable: false });
    }
}

for(const [name, method] of Object.entries(gl2Members)) {
    keep(WebGL2RenderingContext.prototype, name, method);
}

keep(WebGLRenderingContext.prototype, '__bindVertexArray', gl2Members.bindVertexArray);
Object.setPrototypeOf(WebGL2RenderingContext, Object.getPrototypeOf(WebGLRenderingContext));

for(const [Kind, text] of [[WebGLRenderingContext, glNames], [WebGL2RenderingContext, glNames + gl2Names]]) {
    const numbered = [
        ...Array.from({ length: 32 }, (_, idx) => [`TEXTURE${idx}`, 0x84c0 + idx]),
        ...(Kind === WebGL2RenderingContext ? Array.from({ length: 15 }, (_, idx) => [[`COLOR_ATTACHMENT${idx + 1}`, 0x8ce1 + idx], [`DRAW_BUFFER${idx + 1}`, 0x8826 + idx]]).flat() : [])
    ];
    for(const [name, value] of [...glConstants(text), ...numbered]) {
        for(const target of [Kind, Kind.prototype]) {
            Object.defineProperty(target, name, { value, enumerable: true });
        }
    }
}

function openWebGL(canvas, kind, wanted) {
    const version = kind === 'webgl2' ? 2 : 1;
    const options = {
        alpha: true, antialias: true, depth: true, desynchronized: false, failIfMajorPerformanceCaveat: false, powerPreference: 'default',
        premultipliedAlpha: true, preserveDrawingBuffer: false, stencil: false, xrCompatible: false
    };
    for(const name of Object.keys(options)) {
        options[name] = wanted?.[name] ?? options[name];
    }

    const flags = [options.alpha, options.depth, options.stencil, options.antialias, options.premultipliedAlpha, options.preserveDrawingBuffer, version === 2];
    const opened = native.glOpen(canvas.__id, flags.map(Boolean));
    if(!opened.isOpen || options.failIfMajorPerformanceCaveat && !opened.isHardware) {
        const statusMessage = 'The graphics card is not available.';
        canvas.dispatchEvent(new WebGLContextEvent('webglcontextcreationerror', { statusMessage }));

        return null;
    }

    const context = Object.create((version === 2 ? WebGL2RenderingContext : WebGLRenderingContext).prototype);
    const made = new WebGLRenderingContext(canvas, options, version, opened);
    Object.defineProperties(context, Object.getOwnPropertyDescriptors(made));

    return context;
}
