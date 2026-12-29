// Lets a packaged Cowork update itself, from a server on this computer and with a key that exists only for this.
//   node try-update.mjs PACKAGE ARCHIVE TARGET VERSION SEQUENCE [HOME]
// PACKAGE is the folder that delivery.main made, or a Mac app, and ARCHIVE its update. A copy of the package pretends to be
// older. It has to find the update, check it, and be VERSION afterwards. With HOME the new version also has to open its window.
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { generateKeyPairSync } from "node:crypto";
import {
  cpSync,
  createReadStream,
  existsSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const [source, archive, target, version, sequence, home] = process.argv.slice(2);
const work = mkdtempSync(join(process.env.RUNNER_TEMP ?? resolve(dirname(archive)), "try-update-"));
const root = join(work, basename(source));
const mac = target.startsWith("darwin-");
const bin = mac
  ? join(root, "Contents/MacOS")
  : target.startsWith("linux-")
    ? join(root, "usr/bin")
    : root;
const program = join(
  bin,
  mac ? "Cowork" : target.startsWith("windows-") ? "cowork-desktop.exe" : "cowork-desktop",
);
const mark = mac
  ? join(root, "Contents/Resources/cowork-package.json")
  : join(bin, "cowork-package.json");
if (mac) execFileSync("/usr/bin/ditto", [source, root]);
else cpSync(source, root, { recursive: true, verbatimSymlinks: true });

const { privateKey, publicKey } = generateKeyPairSync("ed25519");
const publicText = publicKey
  .export({ format: "der", type: "spki" })
  .subarray(-32)
  .toString("base64");
const real = JSON.parse(readFileSync(mark, "utf8"));
if (
  real.version !== version ||
  real.target !== target ||
  real.sequence !== sequence ||
  !real.publicKey
)
  throw new Error(`The package says ${JSON.stringify(real)}`);
writeFileSync(
  mark,
  JSON.stringify({ ...real, version: "0.0.1", sequence: "1", publicKey: publicText }),
);

const feed = join(work, "feed.json");
const notes = join(work, "notes.md");
writeFileSync(notes, "Only a try.");
const tag = real.channel === "dev" ? `blood-dev-${version}` : `v${version}`;
execFileSync(
  process.execPath,
  [
    join(dirname(fileURLToPath(import.meta.url)), "sign-feed.mjs"),
    real.channel,
    version,
    sequence,
    tag,
    notes,
    feed,
    `${target}=${archive}`,
  ],
  {
    stdio: "inherit",
    env: {
      ...process.env,
      COWORK_UPDATER_SIGNING_KEY: privateKey
        .export({ format: "der", type: "pkcs8" })
        .subarray(-32)
        .toString("base64"),
      COWORK_UPDATER_PUBKEY: publicText,
    },
  },
);

const files = { "/feed.json": feed, [`/${basename(archive)}`]: archive };
const server = createServer((ask, answer) => {
  const path = files[ask.url];
  if (!path) return answer.writeHead(404).end();
  answer.writeHead(200, { "Content-Length": statSync(path).size });
  createReadStream(path).pipe(answer);
});
await new Promise((done) => server.listen(0, "127.0.0.1", done));
try {
  const env = {
    ...process.env,
    COWORK_UPDATE_FEED: `http://127.0.0.1:${server.address().port}/feed.json`,
  };
  const code = await new Promise((done, failed) =>
    spawn(program, home ? ["--update", "--open", "--home", home] : ["--update"], {
      env,
      stdio: "inherit",
    })
      .on("exit", done)
      .on("error", failed),
  );
  if (code !== 0) throw new Error(`--update ended with ${code}`);
  const now = JSON.parse(readFileSync(mark, "utf8"));
  if (JSON.stringify(now) !== JSON.stringify(real))
    throw new Error(`After the update the package says ${JSON.stringify(now)}`);
  const says = spawnSync(program, ["--version"], { encoding: "utf8" }).stdout;
  if (!says.includes(version)) throw new Error(`After the update --version says ${says}`);
  const place = target.startsWith("windows-") ? root : work;
  // A new version that opened has already cleared up.
  if (
    !home &&
    !readdirSync(place).some(
      (n) => n.startsWith(".cowork-update-") && existsSync(join(place, n, "old")),
    )
  )
    throw new Error("The old version isn't where the next start looks for it");
  console.log(`Updated 0.0.1 to ${version} (${target})`);
} finally {
  server.close();
  if (!home) rmSync(work, { recursive: true, force: true });
  else console.log(`The updated app: ${root}`);
}
