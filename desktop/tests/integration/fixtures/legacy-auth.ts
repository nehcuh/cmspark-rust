// Legacy challenge/proof protocol, nehcuh/cmspark@bb8e5318. Test data stays in memory.
import * as crypto from "node:crypto"
/** Fresh per-connection challenge nonce (16 random bytes, hex). */
export function issueChallenge(): string {
  return crypto.randomBytes(16).toString("hex")
}

/**
 * Constant-time verification that `proof` equals HMAC-SHA256(secret, nonce).
 * Returns false on any mismatch (wrong proof, missing proof, length mismatch)
 * without leaking which via timing.
 */
export function verifyProof(secret: string, nonce: string, proof: string): boolean {
  if (!secret || !nonce || typeof proof !== "string" || !proof) return false
  const expected = crypto.createHmac("sha256", secret).update(nonce).digest("hex")
  const a = Buffer.from(expected, "utf8")
  const b = Buffer.from(proof, "utf8")
  if (a.length !== b.length) return false
  try {
    return crypto.timingSafeEqual(a, b)
  } catch {
    return false
  }
}
