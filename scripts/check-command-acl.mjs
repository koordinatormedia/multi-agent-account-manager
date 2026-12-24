// Cek semua perintah frontend (invoke + callCommand + runMuseTalk +
// plugin) terdaftar di build.rs APP_COMMANDS dan
// capabilities/manager.json, supaya tidak ada error "not allowed by ACL".
import { existsSync, readFileSync, readdirSync } from "node:fs";

const fe = new Set();
const pluginCmds = new Set();
for (const file of readdirSync("src").filter((f) => f.endsWith(".ts"))) {
  const src = readFileSync(`src/${file}`, "utf8");
  for (const re of [
    /invoke(?:<[^>]*>)?\(\s*"([a-z0-9_]+)"/g,
    /callCommand(?:<[^>]*>)?\(\s*"([a-z0-9_]+)"/g,
    /runMuseTalk\(\s*"([a-z0-9_]+)"/g,
    /\|\s*"((?:muse_talk|im_channel|group_chat|telegram)_[a-z0-9_]+)"/g,
  ]) {
    for (const m of src.matchAll(re)) fe.add(m[1]);
  }
  for (const m of src.matchAll(/"plugin:([a-z-]+)\|([a-z0-9_]+)"/g)) {
    pluginCmds.add(`${m[1]}|${m[2]}`);
  }
}
const build = readFileSync("src-tauri/build.rs", "utf8");
const appSection = build.split("APP_COMMANDS")[1].split("];")[0];
const app = new Set([...appSection.matchAll(/"([a-z0-9_]+)"/g)].map((m) => m[1]));
const cap = new Set(
  JSON.parse(readFileSync("src-tauri/capabilities/manager.json", "utf8")).permissions,
);
const missing = [...fe].filter(
  (c) => !app.has(c) || !cap.has("allow-" + c.replaceAll("_", "-")),
);
// Plugin account-session: permission "<plugin>:allow-<cmd>" di capabilities.
// Plugin pro: ekstensi lokal opsional, perintahnya di
// src/extensions_local/commands.txt bila ada; tanpa file itu plugin
// memang tidak terpasang dan panggilan frontend ditangani sebagai
// tidak tersedia, jadi hanya dilaporkan, bukan digagalkan.
const proCommandsPath = "src-tauri/src/extensions_local/commands.txt";
const proCommands = existsSync(proCommandsPath)
  ? new Set(
      readFileSync(proCommandsPath, "utf8")
        .split("\n")
        .map((l) => l.trim())
        .filter((l) => l && !l.startsWith("#")),
    )
  : null;
let proSkipped = 0;
for (const pc of pluginCmds) {
  const [plugin, cmd] = pc.split("|");
  if (plugin === "pro") {
    if (!proCommands) {
      proSkipped += 1;
    } else if (!proCommands.has(cmd) && !cap.has(`pro:allow-${cmd.replaceAll("_", "-")}`)) {
      missing.push(`plugin:${pc}`);
    }
  } else if (!cap.has(`${plugin}:allow-${cmd.replaceAll("_", "-")}`)) {
    missing.push(`plugin:${pc}`);
  }
}
if (missing.length) {
  console.error("Perintah frontend belum masuk ACL:", missing.join(", "));
  process.exit(1);
}
console.log(
  `ACL ok: ${fe.size} perintah aplikasi + ${pluginCmds.size - proSkipped} perintah plugin terdaftar` +
    (proSkipped ? ` (${proSkipped} plugin:pro dilewati, ekstensi lokal tidak ada).` : "."),
);
