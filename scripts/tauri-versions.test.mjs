// The Tauri CLI refuses to build when the crate tauri and the npm package @tauri-apps/api differ in
// their major or minor version, and nothing else in `npm run check` runs that CLI. Dependabot
// updates the two in separate pull requests, so `npm run check:tauri` compares the lock files.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");

/** Why the Tauri CLI would refuse these lock files, or null. */
function mismatch(cargoLock, packageLock) {
    const crate = cargoLock.match(/^name = "tauri"\r?\nversion = "([^"]+)"/m)?.[1];
    const api = JSON.parse(packageLock).packages["node_modules/@tauri-apps/api"]?.version;
    assert.ok(crate, "Cargo.lock has no tauri");
    assert.ok(api, "package-lock.json has no @tauri-apps/api");
    const minor = (version) => version.split(".", 2).join(".");
    if (minor(crate) === minor(api)) return null;
    return `tauri ${crate} and @tauri-apps/api ${api} must have the same major and minor version: update them together`;
}

// The other package shows that only the crate named exactly "tauri" is read.
const cargoLock = (version) =>
    `[[package]]\nname = "tauri-build"\nversion = "9.9.9"\n\n[[package]]\nname = "tauri"\nversion = "${version}"\n`;
const packageLock = (version) =>
    JSON.stringify({ packages: { "node_modules/@tauri-apps/api": { version } } });

test("only the patch version may differ", () => {
    assert.equal(mismatch(cargoLock("2.13.1"), packageLock("2.13.0")), null);
    assert.match(mismatch(cargoLock("2.13.1"), packageLock("2.12.0")), /2\.13\.1.*2\.12\.0/);
    assert.match(mismatch(cargoLock("3.13.1"), packageLock("2.13.1")), /3\.13\.1.*2\.13\.1/);
});

test("the locked versions of Tauri match", () => {
    assert.equal(mismatch(read("Cargo.lock"), read("package-lock.json")), null);
});
