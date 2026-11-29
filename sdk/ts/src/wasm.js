// Zero-dependency ESM WASM loader for pob2-wasm (CAP-11 §5.4, §10.1).
// Loads a compiled .wasm module via standard WebAssembly.instantiate, initializes it with
// in-memory Data Pack + parser-rules.json + config-rules.json bytes, and exposes { call(reqObj) }
// for Pob2Client({ transport: 'wasm', wasm }).

const ENCODER = new TextEncoder();
const DECODER = new TextDecoder('utf-8');

// @spec CAP-11#5.4
function toBytes(input, label) {
  if (input instanceof Uint8Array) return input;
  if (input instanceof ArrayBuffer) return new Uint8Array(input);
  if (ArrayBuffer.isView(input)) return new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
  if (typeof input === 'string') return ENCODER.encode(input);
  throw new TypeError(`${label} must be a Uint8Array, ArrayBuffer or string`);
}

// @spec CAP-11#5.4
function writeBytes(exports, bytes) {
  const len = bytes.length;
  if (len === 0) return { ptr: 0, len: 0 };
  const ptr = exports.pob2_alloc(len) >>> 0;
  if (ptr === 0) throw new Error(`pob2_alloc(${len}) returned null`);
  new Uint8Array(exports.memory.buffer, ptr, len).set(bytes);
  return { ptr, len };
}

// @spec CAP-11#5.4
function freeBytes(exports, buf) {
  if (buf && buf.ptr !== 0 && buf.len > 0) exports.pob2_dealloc(buf.ptr, buf.len);
}

// @spec CAP-11#5.4
function readResultJson(exports) {
  const ptr = exports.pob2_result_ptr() >>> 0;
  const len = exports.pob2_result_len() >>> 0;
  if (len === 0) return null;
  const slice = new Uint8Array(exports.memory.buffer, ptr, len);
  return JSON.parse(DECODER.decode(slice));
}

/**
 * Instantiate the pure-Rust WASM module and initialize it with in-memory pack & rule bytes.
 * Returns a transport handle `{ packHash, treeVersions, call(reqObj), dispose() }` suitable for
 * `new Pob2Client({ transport: 'wasm', wasm })`.
 */
// @spec CAP-11#5.4, CAP-11#10.1
export async function createWasmEngine(opts) {
  if (!opts || typeof opts !== 'object') throw new TypeError('createWasmEngine needs an options object');
  const { wasm, pack, parserRules, configRules } = opts;
  if (!wasm) throw new TypeError('createWasmEngine needs opts.wasm (ArrayBuffer, Uint8Array or WebAssembly.Module)');

  let instance;
  if (wasm instanceof WebAssembly.Module) {
    instance = await WebAssembly.instantiate(wasm, {});
  } else {
    const bytes = toBytes(wasm, 'wasm');
    const instantiated = await WebAssembly.instantiate(bytes, {});
    instance = instantiated.instance;
  }

  const exports = instance.exports;
  for (const name of ['memory', 'pob2_alloc', 'pob2_dealloc', 'pob2_init', 'pob2_call', 'pob2_result_ptr', 'pob2_result_len']) {
    if (!(name in exports)) throw new Error(`WASM module missing required export ${name}`);
  }

  const packBytes = toBytes(pack, 'pack');
  const parserBytes = parserRules == null ? new Uint8Array(0) : toBytes(parserRules, 'parserRules');
  const configBytes = configRules == null ? new Uint8Array(0) : toBytes(configRules, 'configRules');

  let packBuf = null;
  let parserBuf = null;
  let configBuf = null;
  let rc;
  let initPayload;
  try {
    packBuf = writeBytes(exports, packBytes);
    parserBuf = writeBytes(exports, parserBytes);
    configBuf = writeBytes(exports, configBytes);
    rc = exports.pob2_init(packBuf.ptr, packBuf.len, parserBuf.ptr, parserBuf.len, configBuf.ptr, configBuf.len);
    initPayload = readResultJson(exports);
  } finally {
    freeBytes(exports, configBuf);
    freeBytes(exports, parserBuf);
    freeBytes(exports, packBuf);
  }

  if (rc !== 0) {
    const msg = initPayload?.error?.message ?? `pob2_init failed with status ${rc}`;
    throw new Error(msg);
  }

  let disposed = false;

  // @spec CAP-11#5.4, CAP-11#7.1
  function call(reqObj) {
    if (disposed) throw new Error('WASM engine has been disposed');
    const text = typeof reqObj === 'string' ? reqObj : JSON.stringify(reqObj);
    const reqBytes = ENCODER.encode(text);
    let reqBuf = null;
    try {
      reqBuf = writeBytes(exports, reqBytes);
      exports.pob2_call(reqBuf.ptr, reqBuf.len);
      return readResultJson(exports);
    } finally {
      freeBytes(exports, reqBuf);
    }
  }

  // @spec CAP-11#5.4
  function dispose() {
    disposed = true;
  }

  return {
    packHash: initPayload?.pack_hash ?? null,
    treeVersions: initPayload?.tree_versions ?? [],
    call,
    dispose,
  };
}

export const loadWasmEngine = createWasmEngine;
