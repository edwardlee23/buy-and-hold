// The READMEs say the same thing in five languages: `npm run check:readmes` checks that their
// headings, code blocks, inline code and links are the same. It cannot see whether the texts are.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const FILES = ["README.md", "README.zh-TW.md", "README.ja.md", "README.de.md", "README.ko.md"];
const BLOCK = /^```.*\n[\s\S]*?^```$/gm;

function outline(file) {
    const text = readFileSync(new URL(`../${file}`, import.meta.url), "utf8").replaceAll(
        "\r\n",
        "\n",
    );
    const prose = text.replace(BLOCK, "");
    const targets = [...prose.matchAll(/\]\(([^)]+)\)|(?:src|href)="([^"]+)"/g)]
        .map((m) => m[1] ?? m[2])
        // Each language may have a recording of its own.
        .map((target) => target.replace(/^docs\/demo\.(?:en|zh-TW)\.gif$/, "docs/demo.gif"));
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
}
