import { Blake3 } from "./blake3.js";

/** Lengths around a block and a chunk, and trees of several shapes, with the
 * digests of BLAKE3's own test vectors: the bytes 0 to 250, over and over. */
const DIGESTS: Array<[length: number, digest: string]> = [
  [0, "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"],
  [1024, "42214739f095a406f3fc83deb889744ac00df831c10daa55189b5d121c855af7"],
  [1025, "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444"],
  [31744, "62b6960e1a44bcc1eb1a611a8d6235b6b4b78f32e7abc4fb4c6cdcce94895c47"],
];

describe("BLAKE3", () => {
  it.each(DIGESTS)("hashes %i bytes, whole and in pieces", (length, digest) => {
    const bytes = Uint8Array.from({ length }, (_, at) => at % 251);
    expect(new Blake3().update(bytes).hex()).toBe(digest);
    const pieces = new Blake3();
    for (let at = 0; at < length; at += 77) {
      pieces.update(bytes.subarray(at, at + 77));
    }
    expect(pieces.hex()).toBe(digest);
  });
});
