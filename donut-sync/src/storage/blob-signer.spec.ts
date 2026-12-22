import { mkdtempSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { BlobSigner } from "./disk-s3-client.js";

describe("BlobSigner", () => {
  let dir: string;

  beforeEach(() => {
    dir = mkdtempSync(join(tmpdir(), "owl-signer-"));
  });

  afterEach(() => {
    rmSync(dir, { recursive: true, force: true });
  });

  const signed = (signer: BlobSigner, expiresIn = 60) => {
    const url = new URL(signer.url("http://owl", "get", "a/b", expiresIn));
    return {
      exp: url.searchParams.get("exp") ?? undefined,
      sig: url.searchParams.get("sig") ?? undefined,
    };
  };

  it("accepts its own link, for that operation, key and time only", () => {
    const signer = new BlobSigner(dir);
    const { exp, sig } = signed(signer);
    expect(signer.verify("get", "a/b", exp, sig)).toBe(true);
    expect(signer.verify("put", "a/b", exp, sig)).toBe(false);
    expect(signer.verify("get", "a/c", exp, sig)).toBe(false);
    expect(signer.verify("get", "a/b", String(Number(exp) + 1), sig)).toBe(
      false,
    );
    expect(signer.verify("get", "a/b", exp, undefined)).toBe(false);
    expect(signer.verify("get", "a/b", undefined, sig)).toBe(false);
  });

  it("refuses a link past its time", () => {
    const signer = new BlobSigner(dir);
    const { exp, sig } = signed(signer, -1);
    expect(signer.verify("get", "a/b", exp, sig)).toBe(false);
  });

  it("keeps its secret across restarts, readable by the server only", () => {
    const { exp, sig } = signed(new BlobSigner(dir));
    expect(new BlobSigner(dir).verify("get", "a/b", exp, sig)).toBe(true);
    expect(statSync(join(dir, "blob-secret")).mode & 0o077).toBe(0);
  });

  // A disk that filled up on the first start, or a backup cut short.
  it.each([
    ["empty", ""],
    ["cut short", "ab12"],
    ["not hex", "zz".repeat(32)],
  ])("never signs with a secret file that is %s", (_, content) => {
    const path = join(dir, "blob-secret");
    writeFileSync(path, content);
    const other = mkdtempSync(join(tmpdir(), "owl-signer-"));
    writeFileSync(join(other, "blob-secret"), content);
    try {
      // Either it refuses to start, or it makes a new secret: two servers with
      // the same damaged file must not accept each other's links.
      let accepted = false;
      try {
        const { exp, sig } = signed(new BlobSigner(other));
        accepted = new BlobSigner(dir).verify("get", "a/b", exp, sig);
      } catch {
        accepted = false;
      }
      expect(accepted).toBe(false);
    } finally {
      rmSync(other, { recursive: true, force: true });
    }
  });
});
