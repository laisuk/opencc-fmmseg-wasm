#!/usr/bin/env node

import fs from "fs";
import path from "path";
import process from "process";

import {detectCjkEncoding} from "../cjkEncodingDetector.js";

const OFFICE_FORMATS = new Set([
    "docx",
    "xlsx",
    "pptx",
    "odt",
    "ods",
    "odp",
    "epub"
]);

async function loadWasm() {
    // The npm package places the bindings beside bin/. Source checkouts use
    // the local wasm-pack output directory instead.
    const base = ["../", "../pkg/"]
        .map(directory => new URL(directory, import.meta.url))
        .find(directory => fs.existsSync(new URL("opencc_fmmseg_wasm.js", directory)));
    if (!base) {
        throw new Error("WASM build not found. Run scripts/prepare-npm.ps1 first.");
    }

    const wasm = await import(new URL("opencc_fmmseg_wasm.js", base).href);
    await wasm.default({
        module_or_path: fs.readFileSync(new URL("opencc_fmmseg_wasm_bg.wasm", base))
    });
    return wasm;
}

function printHelp() {
    console.log(`
opencc-fmmseg WASM CLI

Usage:
  npx opencc-fmmseg convert [options]
  npx opencc-fmmseg office  [options]

Commands:
  convert                     Convert plain text
  office                      Convert Office / EPUB documents

Convert options:
  -i, --input <file>          Input text file; stdin if omitted
  -o, --output <file>         Output text file; stdout if omitted
  -c, --config <conversion>   Conversion config (default: s2t)
  -p, --punct                 Enable punctuation conversion 
  --keep-ids                  Preserve complete IDS expressions during conversion (default: false) 
  -n, --norm-compat           Normalize CJK Compatibility Ideographs before conversion (default: false)
  -E, --norm-compat-extended  Normalize extended Unicode compatibility forms before conversion (default: false)
  --detofu [level]            Replace tofu-risk rare CJK extension chars after conversion
                              level: all | ext-b | ext-c | ext-d | ext-e | ext-f | ext-g | ext-h | ext-i
                              default when omitted value: all  
  -D, --custom-dict <slot:mode:file>
                              Load a custom dictionary.
                              May be specified multiple times.
                              Examples:
                                --custom-dict hkphrasesrev:append:my_hk_dict.txt
                                --custom-dict stphrases:override:terms.txt
  --in-enc <encoding>         Input encoding (default: auto for files, UTF-8 for stdin)
  --out-enc <encoding>        Output encoding (default: utf8)
  -q, --quiet                 Suppress detection and completion messages

Supported input encodings:
  auto
  utf8
  utf16le, utf16be
  utf32le, utf32be
  latin1
  ascii
  gb18030
  gbk       (decoded as gb18030)
  gb2312    (decoded as gb18030)
  big5
  shift_jis
  shift-jis  (alias of shift_jis)

Supported output encodings:
  utf8
  utf16le
  latin1
  ascii

Note: utf8 and utf16le are recommended for output and general-purpose CJK text.

Supported configs:
  s2t, s2tw, s2twp, s2hk, s2hkp, t2s, t2tw, t2twp, t2hk, t2hkp,
  tw2s, tw2sp, tw2t, tw2tp, hk2s, hk2sp, hk2t, hk2tp, jp2t, t2jp, s2seal, t2seal, seal2s, seal2t

Office options:
  -i, --input <file>          Input Office / EPUB file
  -o, --output <file>         Output file
  -c, --config <conversion>   Conversion config (default: s2t)
  -p, --punct                 Enable punctuation conversion
  -f, --format <format>       docx | xlsx | pptx | odt | ods | odp | epub
  -F, --convert-filename      Convert generated output filename stem (default: false)
  --keep-font                 Preserve font-family information (default)
  --no-keep-font              Do not preserve font-family information
  --keep-ids                  Preserve complete IDS expressions during conversion (default: false) 
  -n, --norm-compat           Normalize CJK Compatibility Ideographs before conversion (default: false)
  -E, --norm-compat-extended  Normalize extended Unicode compatibility forms before conversion (default: false)
  --detofu [level]            Replace tofu-risk rare CJK extension chars after conversion
                              level: all | ext-b | ext-c | ext-d | ext-e | ext-f | ext-g | ext-h | ext-i
                              default when omitted value: all
  -D, --custom-dict <slot:mode:file>
                              Load a custom dictionary.
                              May be specified multiple times.
                              Examples:
                                --custom-dict hkphrasesrev:append:my_hk_dict.txt
                                --custom-dict stphrases:override:terms.txt

General options:
  -h, --help                  Show help

Examples:
  npx opencc-fmmseg convert -i a.txt -o b.txt -c s2t
  npx opencc-fmmseg convert -i a.txt -o b.txt -c s2tw -p
  cat a.txt | npx opencc-fmmseg convert -c t2s
  echo "别随便录影侵犯个人隐私权" | npx opencc-fmmseg convert -c s2hkp
  npx opencc-fmmseg convert -i a.txt -o b.txt -c t2s --detofu
  npx opencc-fmmseg convert -i a.txt -o b.txt -c t2s --detofu ext-c
  echo "⿰氵漢" | npx opencc-fmmseg convert -c t2s
  echo "⿰氵漢" | npx opencc-fmmseg convert -c t2s --keep-ids
  echo "聼聼竒羙⽟䂖甁噐⾳" | npx opencc-fmmseg convert -c t2s -E

  npx opencc-fmmseg office -i a.docx -o b.docx -c s2t -p
  npx opencc-fmmseg office -i a.epub -c s2tw
  npx opencc-fmmseg office -i 软件手册.docx -c s2t --convert-filename
`);
}

function getArg(args, shortName, longName, defaultValue = null) {
    const candidates = [shortName, longName].filter(Boolean);

    for (let i = 0; i < args.length; i++) {
        if (!candidates.includes(args[i])) {
            continue;
        }

        const value = args[i + 1];

        if (value === undefined || value.startsWith("-")) {
            throw new Error(`Missing value for option: ${args[i]}`);
        }

        return value;
    }

    return defaultValue;
}

function getArgs(args, shortName, longName) {
    const values = [];
    const candidates = [shortName, longName].filter(Boolean);

    for (let i = 0; i < args.length; i++) {
        if (!candidates.includes(args[i])) {
            continue;
        }

        const value = args[i + 1];

        if (value === undefined || value.startsWith("-")) {
            throw new Error(`Missing value for option: ${args[i]}`);
        }

        values.push(value);
        i++;
    }

    return values;
}

function validateEncoding(value, optionName) {
    let encoding = String(value).trim().toLowerCase();

    if (optionName === "--in-enc") {
        encoding = normalizeInputEncoding(encoding);
        const supported = new Set([
            "auto",
            "utf-8",
            "utf-16le",
            "utf-16be",
            "utf-32le",
            "utf-32be",
            "latin1",
            "ascii",
            "gb18030",
            "big5",
            "shift_jis"
        ]);

        if (!supported.has(encoding)) {
            throw new Error(
                `Unsupported encoding for ${optionName}: ${value}. ` +
                `Supported values: ${Array.from(supported).join(", ")}`
            );
        }

        return encoding;
    }

    if (!Buffer.isEncoding(encoding)) {
        throw new Error(
            `Unsupported encoding for ${optionName}: ${value}. ` +
            "Supported values: utf8, utf16le, latin1, ascii"
        );
    }

    return encoding;
}

function validateInputFile(filePath) {
    let stats;

    try {
        stats = fs.statSync(filePath);
    } catch (err) {
        if (err?.code === "ENOENT") {
            throw new Error(`Input file not found: ${filePath}`);
        }

        throw new Error(
            `Cannot access input file ${filePath}: ${err?.message || err}`
        );
    }

    if (!stats.isFile()) {
        throw new Error(`Input path is not a file: ${filePath}`);
    }
}

function ensureDistinctPaths(input, output) {
    if (!input || !output) {
        return;
    }

    let inputPath = path.resolve(input);
    let outputPath = path.resolve(output);

    if (process.platform === "win32") {
        inputPath = inputPath.toLowerCase();
        outputPath = outputPath.toLowerCase();
    }

    if (inputPath === outputPath) {
        throw new Error("Input and output files must be different.");
    }
}

function parseCustomDictSpec(value) {
    const first = value.indexOf(":");
    const second = value.indexOf(":", first + 1);

    if (first < 0 || second < 0) {
        throw new Error(
            `Invalid custom dictionary specification: ${value}\n` +
            "Expected: <slot>:<append|override>:<file>"
        );
    }

    const slot = value.substring(0, first).trim();
    const rawMode = value.substring(first + 1, second).trim();
    const mode = rawMode.toLowerCase();
    const file = value.substring(second + 1).trim();

    if (!slot) {
        throw new Error("Custom dictionary slot is empty.");
    }

    if (!rawMode) {
        throw new Error("Custom dictionary mode is empty.");
    }

    if (mode !== "append" && mode !== "override") {
        throw new Error(
            `Invalid custom dictionary mode: ${rawMode}. ` +
            "Expected: append or override"
        );
    }

    if (!file) {
        throw new Error("Custom dictionary file is empty.");
    }

    return {
        slot,
        mode,
        pairs: loadCustomDictPairs(file)
    };
}

function readUtf8File(file, description) {
    let bytes;

    try {
        bytes = fs.readFileSync(file);
    } catch (err) {
        if (err?.code === "ENOENT") {
            throw new Error(`${description} not found: ${file}`);
        }

        if (err?.code === "EISDIR") {
            throw new Error(`${description} path is not a file: ${file}`);
        }

        throw new Error(
            `Cannot read ${description.toLowerCase()} ${file}: ` +
            `${err?.message || err}`
        );
    }

    // Reject invalid UTF-8.
    const decoder = new TextDecoder("utf-8", {fatal: true});

    try {
        return decoder.decode(bytes);
    } catch {
        throw new Error(
            `${description} must be encoded as UTF-8: ${file}`
        );
    }
}

function loadCustomDictPairs(file) {
    const text = readUtf8File(file, "Custom dictionary file");
    const lines = text.split(/\r?\n/);
    const pairs = [];

    for (let i = 0; i < lines.length; i++) {
        let line = lines[i];

        if (i === 0 && line.charCodeAt(0) === 0xfeff) {
            line = line.slice(1);
        }

        line = line.trimEnd();

        if (!line || line.trimStart().startsWith("#")) {
            continue;
        }

        const tab = line.indexOf("\t");

        if (tab < 0) {
            throw new Error(
                `Invalid custom dictionary file ${file}:${i + 1}: ` +
                "missing TAB separator"
            );
        }

        const source = line.substring(0, tab).trim();
        const values = line.substring(tab + 1).trim().split(/\s+/);
        const target = values[0] || "";

        if (!source || !target) {
            throw new Error(
                `Invalid custom dictionary file ${file}:${i + 1}: ` +
                "empty source or target"
            );
        }

        pairs.push([source, target]);
    }

    if (pairs.length === 0) {
        throw new Error(
            `Custom dictionary file contains no usable entries: ${file}`
        );
    }

    return pairs;
}

function hasFlag(args, shortName, longName) {
    return (
        (shortName && args.includes(shortName)) ||
        (longName && args.includes(longName))
    );
}

function readInputText(filePath, encoding, quiet) {
    if (filePath) {
        validateInputFile(filePath);
    }

    const bytes = fs.readFileSync(filePath || 0);
    const autoDetect = encoding === "auto" && Boolean(filePath) && bytes.length > 0;
    const detected = detectCjkEncoding(autoDetect ? bytes : bytes.subarray(0, 4));
    if (autoDetect) {
        if (!detected.detected) {
            throw new Error(`Could not determine the encoding of '${filePath}'. Specify it with --in-enc <encoding>.`);
        }
        if (!quiet) {
            console.error(`Detected input encoding: ${detected.name}.`);
        }
    }

    const resolved = autoDetect || detected.bomSize > 0
        ? detected.encoding
        : encoding === "auto" ? "utf-8" : encoding;
    const content = bytes.subarray(detected.bomSize);
    switch (resolved) {
        case "ascii":
        case "latin1":
            return content.toString(resolved);
        case "utf-32le":
        case "utf-32be":
            return decodeUtf32(content, resolved === "utf-32le");
        default:
            return new TextDecoder(resolved, {
                ignoreBOM: true,
                fatal: resolved === "big5" || resolved === "gb18030" || resolved === "shift_jis"
            }).decode(content);
    }
}

function decodeUtf32(bytes, littleEndian) {
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    let text = "";
    let offset = 0;
    for (; offset + 4 <= view.byteLength; offset += 4) {
        const scalar = view.getUint32(offset, littleEndian);
        text += scalar > 0x10ffff || (scalar >= 0xd800 && scalar <= 0xdfff)
            ? "\uFFFD"
            : String.fromCodePoint(scalar);
    }
    return offset === view.byteLength ? text : text + "\uFFFD";
}

function normalizeInputEncoding(encoding) {
    switch (encoding) {
        case "utf8":
            return "utf-8";
        case "utf16":
        case "utf-16":
        case "utf16le":
            return "utf-16le";
        case "utf16be":
            return "utf-16be";
        case "utf32":
        case "utf-32":
        case "utf32le":
            return "utf-32le";
        case "utf32be":
            return "utf-32be";
        case "gb2312":
        case "gbk":
            return "gb18030";
        case "shift-jis":
            return "shift_jis";
        default:
            return encoding;
    }
}

function writeOutputText(filePath, text, encoding) {
    if (!filePath) {
        process.stdout.write(text);
        return;
    }

    fs.writeFileSync(filePath, text, encoding);
}

function inferOfficeFormat(inputFile, explicitFormat) {
    if (explicitFormat) {
        const normalized = explicitFormat.trim().toLowerCase();

        if (!OFFICE_FORMATS.has(normalized)) {
            throw new Error(
                `Invalid office format: ${explicitFormat}. ` +
                `Valid formats: ${Array.from(OFFICE_FORMATS).join(", ")}`
            );
        }

        return normalized;
    }

    const ext = path.extname(inputFile).slice(1).toLowerCase();

    if (!OFFICE_FORMATS.has(ext)) {
        throw new Error(
            `Invalid Office file extension: .${ext || "(none)"}. ` +
            "Valid extensions: .docx | .xlsx | .pptx | .odt | .ods | .odp | .epub"
        );
    }

    return ext;
}

function makeDefaultOfficeOutput(
    inputFile,
    officeFormat,
    convertStem = null
) {
    const parsed = path.parse(inputFile);

    const stem = convertStem
        ? convertStem(parsed.name)
        : parsed.name;

    return path.join(
        parsed.dir || process.cwd(),
        `${stem}_converted.${officeFormat}`
    );
}

function applyOutputExtension(outputFile, officeFormat) {
    if (path.extname(outputFile)) {
        return outputFile;
    }

    return `${outputFile}.${officeFormat}`;
}

function parseDetofuLevel(value, DetofuLevelWasm) {
    if (value === null || value === undefined || value === true) {
        return DetofuLevelWasm.ExtB; // "all"
    }

    const normalized = String(value).trim().toLowerCase();

    switch (normalized) {
        case "":
        case "all":
        case "ext-b":
        case "extb":
        case "b":
            return DetofuLevelWasm.ExtB;
        case "ext-c":
        case "extc":
        case "c":
            return DetofuLevelWasm.ExtC;
        case "ext-d":
        case "extd":
        case "d":
            return DetofuLevelWasm.ExtD;
        case "ext-e":
        case "exte":
        case "e":
            return DetofuLevelWasm.ExtE;
        case "ext-f":
        case "extf":
        case "f":
            return DetofuLevelWasm.ExtF;
        case "ext-g":
        case "extg":
        case "g":
            return DetofuLevelWasm.ExtG;
        case "ext-h":
        case "exth":
        case "h":
            return DetofuLevelWasm.ExtH;
        case "ext-i":
        case "exti":
        case "i":
            return DetofuLevelWasm.ExtI;
        default:
            throw new Error(
                `Invalid detofu level: ${value}. ` +
                `Valid values: all | ext-b | ext-c | ext-d | ext-e | ext-f | ext-g | ext-h | ext-i`
            );
    }
}

async function runConvert(args) {
    const input = getArg(args, "-i", "--input");
    const output = getArg(args, "-o", "--output");
    ensureDistinctPaths(input, output);

    const config = getArg(args, "-c", "--config", "s2t");
    const inEnc = validateEncoding(
        getArg(args, null, "--in-enc", "auto"),
        "--in-enc"
    );

    const outEnc = validateEncoding(
        getArg(args, null, "--out-enc", "utf8"),
        "--out-enc"
    );
    const quiet = hasFlag(args, "-q", "--quiet");
    const punct = hasFlag(args, "-p", "--punct");
    const keepIds = hasFlag(args, null, "--keep-ids");
    const normCompat = hasFlag(args, "-n", "--norm-compat");
    const normCompatExtended = hasFlag(args, "-E", "--norm-compat-extended");
    const customDicts = getArgs(args, "-D", "--custom-dict")
        .map(parseCustomDictSpec);

    const {OpenccWasm, DetofuLevelWasm} = await loadWasm();
    const detofuIndex = args.indexOf("--detofu");
    const detofuEnabled = detofuIndex !== -1;
    let detofuLevel = null;

    if (detofuEnabled) {
        const next = args[detofuIndex + 1];

        if (!next || next.startsWith("-")) {
            detofuLevel = parseDetofuLevel("all", DetofuLevelWasm);
        } else {
            detofuLevel = parseDetofuLevel(next, DetofuLevelWasm);
        }
    }

    // const cc = new OpenccWasm(config);
    const cc = customDicts.length === 0
        ? new OpenccWasm(config)
        : OpenccWasm.newWithCustomDicts(config, customDicts);

    if (keepIds) {
        cc.setPreserveIds(true);
    }

    // Prompt user if reading from interactive terminal
    if (!input && process.stdin.isTTY) {
        console.error("Input text to convert, <Ctrl+Z>/<Ctrl+D> to submit:");
    }

    let inputText = readInputText(input, inEnc, quiet);

    if (normCompatExtended) {
        inputText = cc.normalizeCompatExtended(inputText);
    } else if (normCompat) {
        inputText = cc.normalizeCompat(inputText);
    }

    let outputText = cc.convert(inputText, punct);

    if (detofuEnabled) {
        outputText = cc.detofu(outputText, detofuLevel);
    }

    writeOutputText(output, outputText, outEnc);

    const inFrom = input || "<stdin>";
    const outTo = output || "stdout";

    if (!quiet && process.stderr.isTTY) {
        if (!output && outputText && !outputText.endsWith("\n")) {
            console.error();
        }

        const suffixParts = [];

        if (normCompatExtended) {
            suffixParts.push("norm-compat-extended");
        } else if (normCompat) {
            suffixParts.push("norm-compat");
        }

        if (detofuEnabled) suffixParts.push("detofu");
        if (keepIds) suffixParts.push("keep-ids");

        for (const spec of customDicts) {
            suffixParts.push(`custom:${spec.slot}:${spec.mode}`);
        }

        const suffix = suffixParts.length ? `, ${suffixParts.join(", ")}` : "";
        console.error(`Conversion completed (${cc.getConfig()}${suffix}): ${inFrom} -> ${outTo}`);
    }
}

async function runOffice(args) {
    const input = getArg(args, "-i", "--input");
    let output = getArg(args, "-o", "--output");
    const config = getArg(args, "-c", "--config", "s2t");
    const explicitFormat = getArg(args, "-f", "--format");
    const punct = hasFlag(args, "-p", "--punct");
    const convertFilename = hasFlag(args, "-F", "--convert-filename");
    const keepFont = !hasFlag(args, null, "--no-keep-font");
    const normCompat = hasFlag(args, "-n", "--norm-compat");
    const normCompatExtended = hasFlag(args, "-E", "--norm-compat-extended");

    const {OpenccWasm, DetofuLevelWasm, NormalizeModeWasm} = await loadWasm();
    const normMode = normCompatExtended
        ? NormalizeModeWasm.CompatExtended
        : normCompat
            ? NormalizeModeWasm.Compat
            : NormalizeModeWasm.None;

    const detofuIndex = args.indexOf("--detofu");
    const detofuEnabled = detofuIndex !== -1;
    let detofuLevel;

    if (detofuEnabled) {
        const next = args[detofuIndex + 1];

        detofuLevel = (!next || next.startsWith("-"))
            ? parseDetofuLevel("all", DetofuLevelWasm)
            : parseDetofuLevel(next, DetofuLevelWasm);
    }

    const customDicts = getArgs(args, "-D", "--custom-dict")
        .map(parseCustomDictSpec);

    if (!input) {
        throw new Error("Input file is missing.");
    }

    validateInputFile(input);

    const officeFormat = inferOfficeFormat(input, explicitFormat);

    // const cc = new OpenccWasm(config);
    const cc = customDicts.length === 0
        ? new OpenccWasm(config)
        : OpenccWasm.newWithCustomDicts(config, customDicts);

    const keepIds = hasFlag(args, null, "--keep-ids");

    if (keepIds) {
        cc.setPreserveIds(true);
    }

    const filenameConverter = convertFilename
        ? text => {
            let result = text;

            if (normCompatExtended) {
                result = cc.normalizeCompatExtended(result);
            } else if (normCompat) {
                result = cc.normalizeCompat(result);
            }

            result = cc.convert(result, punct);

            if (detofuEnabled) {
                result = cc.detofu(result, detofuLevel);
            }

            return result;
        }
        : null;

    if (!output) {
        output = makeDefaultOfficeOutput(input, officeFormat, filenameConverter);
        console.error(`Output file not specified. Using: ${output}`);
    } else {
        output = applyOutputExtension(output, officeFormat);
    }

    ensureDistinctPaths(input, output);

    const inputBytes = fs.readFileSync(input);

    const outputBytes = cc.convertOfficeBytesPipeline(
        inputBytes,
        officeFormat,
        punct,
        keepFont,
        normMode,
        detofuLevel
    );

    fs.writeFileSync(output, outputBytes);

    console.error(`Conversion completed (${cc.getConfig()}, ${officeFormat}): ${input} -> ${output}`);
}

async function main() {
    const args = process.argv.slice(2);

    if (args.length === 0 || hasFlag(args, "-h", "--help")) {
        printHelp();
        return;
    }

    const command = args[0];

    switch (command) {
        case "convert":
            if (hasFlag(args.slice(1), "-h", "--help")) {
                printHelp();
                return;
            }
            await runConvert(args.slice(1));
            break;

        case "office":
            if (hasFlag(args.slice(1), "-h", "--help")) {
                printHelp();
                return;
            }
            await runOffice(args.slice(1));
            break;

        default:
            console.error(`Unknown command: ${command}`);
            printHelp();
            process.exit(1);
    }
}

main().catch(err => {
    console.error(`Error: ${err && err.message ? err.message : err}`);
    process.exitCode = 1;
});
