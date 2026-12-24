// The READMEs say the same thing in five languages: `npm run check:readmes` checks that their
// headings, code blocks, inline code and links are the same, and that each shows the recording of
// its own language. It cannot see whether the texts are the same.

import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { test } from "node:test";

const FILES = ["README.md", "README.zh-TW.md", "README.ja.md", "README.de.md", "README.ko.md"];
/** A recording of the demo, with its language. */
const RECORDING = /^docs\/demo\.([\w-]+)\.gif$/;
const BLOCK = /^```.*\n[\s\S]*?^```$/gm;

function read(file) {
    const text = readFileSync(new URL(`../${file}`, import.meta.url), "utf8");
    return text.replaceAll("\r\n", "\n");
}

/** Where the links and images outside the code blocks point. */
function linksOf(prose) {
    return [...prose.matchAll(/\]\(([^)]+)\)|(?:src|href)="([^"]+)"/g)].map((m) => m[1] ?? m[2]);
}

function outline(file) {
    const text = read(file);
    const prose = text.replace(BLOCK, "");
    const targets = linksOf(prose)
        // Each language has a recording of its own; see the last test.
        .filter((target) => !RECORDING.test(target));
    return {
        headings: prose.match(/^#+(?= )/gm),
        // Comments and the placeholders in <> are translated.
        blocks: text
            .match(BLOCK)
            .map((block) => block.replace(/<[^>\n]+>/g, "<>").replace(/ *# .*$/gm, " #")),
        code: [...prose.matchAll(/`([^`\n]+)`/g)]
            .map((m) => m[1].replace(/<[^>\n]+>/g, "<>"))
            .sort(),
        links: targets.filter((target) => !FILES.includes(target)).sort(),
        readmes: targets.filter((target) => FILES.includes(target)),
    };
}

const { readmes: _, ...english } = outline("README.md");

for (const file of FILES) {
    test(`${file} has the headings, code and links of README.md`, () => {
        const { readmes, ...rest } = outline(file);
        assert.deepEqual(rest, english);
        assert.deepEqual(
            readmes,
            FILES.filter((other) => other !== file),
            "links to the other READMEs",
        );
    });

    test(`${file} shows the recording of its own language`, () => {
        const lang = /^README\.(.+)\.md$/.exec(file)?.[1] ?? "en";
        const shown = linksOf(read(file).replace(BLOCK, "")).filter((l) => RECORDING.test(l));
        assert.deepEqual(shown, [`docs/demo.${lang}.gif`]);
        assert.ok(existsSync(new URL(`../${shown[0]}`, import.meta.url)), shown[0]);
    });
}
