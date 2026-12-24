// Cek semua perintah invoke frontend terdaftar di build.rs APP_COMMANDS
// dan capabilities/manager.json, supaya tidak ada error "not allowed by ACL".
import { readFileSync } from "node:fs";

const main = readFileSync("src/main.ts", "utf8");
const fe = new Set();
for (const re of [
  /invoke(?:<[^>]*>)?\(\s*"([a-z0-9_]+)"/g,
  /runMuseTalk\(\s*"([a-z0-9_]+)"/g,
  /\|\s*"((?:muse_talk|im_channel|group_chat|telegram)_[a-z0-9_]+)"/g,
]) {
  for (const m of main.matchAll(re)) fe.add(m[1]);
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
if (missing.length) {
  console.error("Perintah frontend belum masuk ACL:", missing.join(", "));
  process.exit(1);
}
console.log(`ACL ok: ${fe.size} perintah frontend semua terdaftar.`);
