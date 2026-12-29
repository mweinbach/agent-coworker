// Writes the signed feed that installed copies of the Blood app read to update themselves.
//   node sign-feed.mjs CHANNEL VERSION SEQUENCE TAG NOTES_FILE OUT TARGET=FILE...
// COWORK_UPDATER_SIGNING_KEY is the base64 seed of the Ed25519 key, and COWORK_UPDATER_PUBKEY the public key that is in the
// packages. The two have to belong together. The signed text is the one that blood/updater/src/signatures.blood checks.
// It is Node's own cryptography because nobody has audited Blood's, and nothing here comes from outside of Node.
import { createHash, createPrivateKey, createPublicKey, sign, verify } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { basename } from "node:path";

const [channel, version, sequence, tag, notesFile, out, ...files] = process.argv.slice(2);
if (
  !/^(stable|dev)$/.test(channel ?? "") ||
  !/^\d+\.\d+\.\d+$/.test(version ?? "") ||
  !/^[1-9]\d{0,14}$/.test(sequence ?? "") ||
  !tag ||
  files.length === 0
) {
  console.error(
    "Usage: node sign-feed.mjs CHANNEL VERSION SEQUENCE TAG NOTES_FILE OUT TARGET=FILE...",
  );
  process.exit(2);
}
const seed = Buffer.from((process.env.COWORK_UPDATER_SIGNING_KEY ?? "").trim(), "base64");
if (seed.length !== 32)
  throw new Error("COWORK_UPDATER_SIGNING_KEY is not a base64 seed of 32 bytes");
const key = createPrivateKey({
  key: Buffer.concat([Buffer.from("302e020100300506032b657004220420", "hex"), seed]),
  format: "der",
  type: "pkcs8",
});
const publicKey = createPublicKey(key);
const raw = publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("base64");
if (raw !== (process.env.COWORK_UPDATER_PUBKEY ?? "").trim())
  throw new Error("COWORK_UPDATER_SIGNING_KEY does not belong to COWORK_UPDATER_PUBKEY");

const targets = {};
for (const pair of files.sort()) {
  const at = pair.indexOf("=");
  if (at <= 0 || at === pair.length - 1) throw new Error(`Not a target and a file: ${pair}`);
  const target = pair.slice(0, at);
  const path = pair.slice(at + 1);
  const name = basename(path);
  if (!/^[a-z0-9_-]+$/.test(target) || !/^[A-Za-z0-9._-]+$/.test(name) || targets[target])
    throw new Error(`Not a target and a file: ${pair}`);
  const bytes = readFileSync(path);
  const sha256 = createHash("sha256").update(bytes).digest("hex");
  const fields = [
    "rune-update-v1",
    "target",
    "cowork",
    "desktop-blood",
    channel,
    sequence,
    version,
    target,
    String(bytes.length),
    `sha256:${sha256}`,
  ];
  const message = Buffer.from(fields.map((f) => `${f}\0`).join(""));
  const signature = sign(null, message, key);
  if (!verify(null, message, publicKey, signature))
    throw new Error("The signature does not verify");
  targets[target] = {
    url: `https://github.com/mweinbach/agent-coworker/releases/download/${tag}/${name}`,
    size: bytes.length,
    sha256,
    signature: signature.toString("base64"),
  };
}
const notes = readFileSync(notesFile, "utf8").trim();
const feed = {
  schema: 1,
  app: "cowork",
  artifact: "desktop-blood",
  channel,
  sequence: Number(sequence),
  release: { version, rollout_percent: 100, ...(notes ? { notes } : {}), targets },
};
writeFileSync(out, `${JSON.stringify(feed, null, 2)}\n`);
console.log(`${out}: ${channel} ${version}, ${Object.keys(targets).join(", ")}`);
