import {readFileSync} from "node:fs";
import {fileURLToPath} from "node:url";
import {dirname, join} from "node:path";
import {throws} from "node:assert/strict";

import init, {OpenccWasm} from "../pkg/opencc_fmmseg_wasm.js";

const __filename = fileURLToPath(import.meta.url);
const __dirname = dirname(__filename);

const wasmPath = join(__dirname, "../pkg/opencc_fmmseg_wasm_bg.wasm");
const wasmBytes = readFileSync(wasmPath);

await init({
    module_or_path: wasmBytes
});

function expectEqual(actual, expected, message) {
    if (actual !== expected) {
        throw new Error(
            `${message}\nExpected: ${expected}\nActual:   ${actual}`
        );
    }
}

const cc = OpenccWasm.newWithCustomDicts("s2t", [
    {
        slot: "STPhrases",
        mode: "Append",
        pairs: [
            ["帕兰蒂尔", "柏蘭蒂爾"],
            ["软件", "軟體"],
        ],
    },
]);

const input = "帕兰蒂尔软件";
const output = cc.convert(input, false);

console.log(output);

expectEqual(
    output,
    "柏蘭蒂爾軟體",
    "convert() failed"
);

cc.free();

const characterSlots = [
    "STCharacters", "TSCharacters",
    "HKVariants", "HKVariantsRev", "TWVariants", "TWVariantsRev",
    "JPSCharacters", "JPSCharactersRev",
    "SealCharacters", "SealCharactersRev", "SealVariants", "SealVariantsRev",
    "STPunctuations", "TSPunctuations",
];

const invalidPairs = [
    ["", "漢", "key"],
    ["汉字", "漢", "key"],
    ["e\u0301", "漢", "key"],
    ["𠀀", "", "replacement"],
    ["𠀀", "漢字", "replacement"],
    ["𠀀", "e\u0301", "replacement"],
];

for (const mode of ["Append", "Override"]) {
    for (const slot of characterSlots) {
        for (const [source, replacement, field] of invalidPairs) {
            throws(
                () => OpenccWasm.newWithCustomDicts("s2t", [
                    {slot, mode, pairs: [[source, replacement]]},
                ]),
                error => {
                    const message = String(error);
                    return message.includes(slot) && message.includes(field)
                        && message.includes("exactly one Unicode scalar");
                },
                `${slot} ${mode} should reject invalid ${field}`
            );
        }
    }

    const scalarConverter = OpenccWasm.newWithCustomDicts("s2t", characterSlots.map(slot => ({
        slot,
        mode,
        pairs: [["𠀀", "𠮷"], ["𠀁", "𠀁"]],
    })));
    expectEqual(scalarConverter.convert("𠀀𠀁", false), "𠮷𠀁", `${mode} scalar mappings failed`);
    scalarConverter.free();
}

const reset = OpenccWasm.newWithCustomDicts("s2t", [
    {slot: "STCharacters", mode: "Override", pairs: []},
    {slot: "STPhrases", mode: "Append", pairs: [["汉字", "漢字詞"]]},
]);
expectEqual(reset.convert("汉字", false), "漢字詞", "Multi-scalar phrase mapping failed");
reset.free();

console.log("Custom dict WASM test passed.");
