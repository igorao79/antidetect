/**
 * BLAKE3, the hash the app's manifests name a profile's files by. Node has
 * none, and the server only ever hashes whole files with it.
 */
const IV = Int32Array.of(
  0x6a09e667,
  0xbb67ae85,
  0x3c6ef372,
  0xa54ff53a,
  0x510e527f,
  0x9b05688c,
  0x1f83d9ab,
  0x5be0cd19,
);
const PERMUTATION = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];
const ROUNDS = 7;
const BLOCK_BYTES = 64;
const CHUNK_BYTES = 1024;
const CHUNK_START = 1;
const CHUNK_END = 2;
const PARENT = 4;
const ROOT = 8;

/** Which word of the block each step takes, round after round. */
const SCHEDULE = (() => {
  const steps: number[] = [];
  let words = PERMUTATION.map((_, index) => index);
  for (let round = 0; round < ROUNDS; round++) {
    steps.push(...words);
    words = PERMUTATION.map((from) => words[from]);
  }
  return Uint8Array.from(steps);
})();

const state = new Int32Array(16);

function mix(
  a: number,
  b: number,
  c: number,
  d: number,
  x: number,
  y: number,
): void {
  let va = (state[a] + state[b] + x) | 0;
  let vd = state[d] ^ va;
  vd = (vd >>> 16) | (vd << 16);
  let vc = (state[c] + vd) | 0;
  let vb = state[b] ^ vc;
  vb = (vb >>> 12) | (vb << 20);
  va = (va + vb + y) | 0;
  vd ^= va;
  vd = (vd >>> 8) | (vd << 24);
  vc = (vc + vd) | 0;
  vb ^= vc;
  state[a] = va;
  state[b] = (vb >>> 7) | (vb << 25);
  state[c] = vc;
  state[d] = vd;
}

function compress(
  chaining: Int32Array,
  words: Int32Array,
  counter: number,
  length: number,
  flags: number,
): Int32Array {
  state.set(chaining);
  state.set(IV.subarray(0, 4), 8);
  state[12] = counter | 0;
  state[13] = Math.floor(counter / 2 ** 32) | 0;
  state[14] = length;
  state[15] = flags;
  for (let at = 0; at < SCHEDULE.length; at += 16) {
    const word = (step: number) => words[SCHEDULE[at + step]];
    mix(0, 4, 8, 12, word(0), word(1));
    mix(1, 5, 9, 13, word(2), word(3));
    mix(2, 6, 10, 14, word(4), word(5));
    mix(3, 7, 11, 15, word(6), word(7));
    mix(0, 5, 10, 15, word(8), word(9));
    mix(1, 6, 11, 12, word(10), word(11));
    mix(2, 7, 8, 13, word(12), word(13));
    mix(3, 4, 9, 14, word(14), word(15));
  }
  return Int32Array.from(IV, (_, index) => state[index] ^ state[index + 8]);
}

function parent(left: Int32Array, right: Int32Array, flags: number) {
  const words = new Int32Array(16);
  words.set(left);
  words.set(right, 8);
  return compress(IV, words, 0, BLOCK_BYTES, PARENT | flags);
}

export class Blake3 {
  private readonly chunk = new Uint8Array(CHUNK_BYTES);
  private readonly view = new DataView(this.chunk.buffer);
  private readonly words = new Int32Array(16);
  private filled = 0;
  /** Whole chunks hashed so far. */
  private chunks = 0;
  /** The finished subtrees, the largest first. */
  private readonly subtrees: Int32Array[] = [];

  update(bytes: Uint8Array): this {
    for (let at = 0; at < bytes.length; ) {
      // The last chunk is kept back: only the end knows whether it is the root.
      if (this.filled === CHUNK_BYTES) this.finishChunk();
      const taken = Math.min(CHUNK_BYTES - this.filled, bytes.length - at);
      this.chunk.set(bytes.subarray(at, at + taken), this.filled);
      this.filled += taken;
      at += taken;
    }
    return this;
  }

  hex(): string {
    let node = this.hashChunk(this.subtrees.length === 0 ? ROOT : 0);
    for (let left = this.subtrees.length - 1; left >= 0; left--) {
      node = parent(this.subtrees[left], node, left === 0 ? ROOT : 0);
    }
    const out = Buffer.alloc(32);
    node.forEach((word, index) => {
      out.writeInt32LE(word, index * 4);
    });
    return out.toString("hex");
  }

  private finishChunk(): void {
    let node = this.hashChunk(0);
    this.chunks += 1;
    this.filled = 0;
    for (let count = this.chunks; count % 2 === 0; count /= 2) {
      node = parent(this.subtrees.pop() as Int32Array, node, 0);
    }
    this.subtrees.push(node);
  }

  private hashChunk(flags: number): Int32Array {
    this.chunk.fill(0, this.filled);
    let node: Int32Array = IV;
    let start = CHUNK_START;
    let at = 0;
    for (; at + BLOCK_BYTES < this.filled; at += BLOCK_BYTES) {
      node = this.hashBlock(node, at, BLOCK_BYTES, start);
      start = 0;
    }
    return this.hashBlock(
      node,
      at,
      this.filled - at,
      start | CHUNK_END | flags,
    );
  }

  private hashBlock(
    node: Int32Array,
    at: number,
    length: number,
    flags: number,
  ): Int32Array {
    for (let word = 0; word < 16; word++) {
      this.words[word] = this.view.getInt32(at + word * 4, true);
    }
    return compress(node, this.words, this.chunks, length, flags);
  }
}
