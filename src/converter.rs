//! # OfficeConverter Module
//!
//! This module provides the [`OfficeConverter`] type for converting text inside
//! ZIP-based Office, OpenDocument, and EPUB packages.
//!
//! The package layer is conversion-policy-independent: its generic core accepts a
//! caller-supplied `Fn(&str) -> String` text transformer. The long-standing
//! OpenCC-specific APIs are retained as compatibility wrappers and adapt
//! `OpenCC::convert` into that generic core.
//!
//! ## Supported Formats
//! - `.docx` (Word)
//! - `.xlsx` (Excel)
//! - `.pptx` (PowerPoint, including slides, notes, masters, layouts & comments)
//! - `.odt`, `.ods`, `.odp` (LibreOffice / OpenDocument)
//! - `.epub` (E-books)
//!
//! ## Features
//! - Converts Office / EPUB containers directly from bytes in memory
//! - Reuses the same generic ZIP streaming core for optional native file I/O
//! - Validates temporary output before replacing the destination without deleting it
//! - Uses exclusive temporary files and preserves the destination on failure
//!   (atomic replacement on Unix; no atomicity guarantee on Windows)
//! - Supports a generic `Fn(&str) -> String` text-conversion pipeline
//! - Retains the legacy OpenCC-specific conversion APIs
//! - Optionally converts punctuation
//! - Optionally preserves original fonts (masking and restoring)
//! - Repackages into a valid archive
//!   - EPUBs ensure `mimetype` is the first entry and stored uncompressed
//!
//! ## Example
//! ```rust,no_run
//! use opencc_fmmseg::OpenCC;
//! use crate::converter::OfficeConverter;
//!
//! let opencc = OpenCC::new();
//! let result = OfficeConverter::convert(
//!     "input.docx",
//!     "output.docx",
//!     "docx",
//!     &opencc,
//!     "s2t",
//!     true,   // punctuation
//!     true    // keep fonts
//! ).unwrap();
//!
//! assert!(result.success);
//! println!("{}", result.message);
//! ```
use std::collections::HashMap;
#[cfg(not(target_arch = "wasm32"))]
use std::fs::{self, File};
#[cfg(not(target_arch = "wasm32"))]
use std::io::BufReader;
use std::io::{self, Cursor, Read, Seek, Write};
#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};

use crate::zip::{
    CompressionMethod, ZipArchive, ZipWriter,
    write::{ExtendedFileOptions, FileOptions},
};
use regex::{Captures, Regex};

use crate::text_converter::TextConverter;
use opencc_fmmseg::OpenCC;

/// Result of a document conversion operation.
///
/// Holds a success flag and an explanatory message.
#[cfg(not(target_arch = "wasm32"))]
pub struct ConversionResult {
    pub success: bool,
    pub message: Box<str>,
}

/// Converter for Office and EPUB documents.
///
/// `OfficeConverter` owns package traversal, target-part selection, font
/// protection, ZIP safety, XLSX inline-string handling, EPUB packaging rules,
/// and output validation. Text transformation itself is supplied by the caller
/// to the generic core as `Fn(&str) -> String`.
///
/// The OpenCC-specific public methods remain for backward compatibility and are
/// implemented as thin adapters over the generic core.
pub struct OfficeConverter;

/// Precompiled regex patterns for extracting fonts
/// from XML or XHTML text inside supported formats.
struct FontPatterns {
    docx: Regex,
    xlsx: Regex,
    pptx: Regex,
    odt: Regex,
    epub: Regex,
}

impl FontPatterns {
    /// Initialize all regex patterns once.
    fn new() -> Self {
        Self {
            docx: Regex::new(r#"(w:(?:eastAsia|ascii|hAnsi|cs)=")(.*?)(")"#).unwrap(),
            xlsx: Regex::new(r#"(val=")(.*?)(")"#).unwrap(),
            pptx: Regex::new(r#"(typeface=")(.*?)(")"#).unwrap(),
            odt: Regex::new(r#"((?:style:font-name(?:-asian|-complex)?|svg:font-family|style:name)=['"])([^'"]+)(['"])"#).unwrap(),
            epub: Regex::new(r#"(font-family\s*:\s*)([^;"']+)"#).unwrap(),
        }
    }

    /// Return the regex for a given Office/EPUB format, if available.
    fn get_pattern(&self, format: &str) -> Option<&Regex> {
        match format {
            "docx" => Some(&self.docx),
            "xlsx" => Some(&self.xlsx),
            "pptx" => Some(&self.pptx),
            "odt" | "ods" | "odp" => Some(&self.odt),
            "epub" => Some(&self.epub),
            _ => None,
        }
    }
}

/// Precompiled regex patterns for XLSX inline-string handling.
struct XlsxPatterns {
    any_cell: Regex,
    text_node: Regex,
}

impl XlsxPatterns {
    fn new() -> Self {
        Self {
            any_cell: Regex::new(r#"<c\b[^>]*>.*?</c>"#).unwrap(),
            text_node: Regex::new(r#"(<t\b[^>]*>)(.*?)(</t>)"#).unwrap(),
        }
    }
}

// Use thread_local for regex patterns to avoid recompilation
thread_local! {
    /// Thread-local storage for font regex patterns.
    ///
    /// Ensures regexes are compiled once per thread, avoiding
    /// global lock contention and reallocation overhead.
    static FONT_PATTERNS: FontPatterns = FontPatterns::new();

    /// Thread-local storage for XLSX inline-string regex patterns.
    static XLSX_PATTERNS: XlsxPatterns = XlsxPatterns::new();
}

impl OfficeConverter {
    /// Convert an input Office/EPUB file using OpenCC and output a new archive.
    ///
    /// # Arguments
    /// - `input_path`: Path to the input `.docx`, `.xlsx`, `.pptx`, `.odt`, `.ods`, `.odp`, or `.epub` file
    /// - `output_path`: Path to save the converted file
    /// - `format`: File format string (e.g. `"docx"`, `"epub"`)
    /// - `helper`: Reference to an `OpenCC` instance
    /// - `config`: OpenCC conversion config (e.g. `"s2t"`)
    /// - `punctuation`: Whether to convert punctuation
    /// - `keep_font`: Whether to preserve original font declarations
    ///
    /// # Returns
    /// A `ConversionResult` with success flag and status message.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn convert(
        input_path: &str,
        output_path: &str,
        format: &str,
        helper: &OpenCC,
        config: &str,
        punctuation: bool,
        keep_font: bool,
    ) -> io::Result<ConversionResult> {
        Self::convert_path_stream(
            input_path,
            output_path,
            format,
            helper,
            config,
            punctuation,
            keep_font,
        )
    }

    /// Convert a ZIP-based Office / EPUB document entirely in memory using OpenCC.
    ///
    /// This is the legacy OpenCC-specific API and is retained for compatibility.
    /// Internally it adapts `OpenCC::convert` to the generic
    /// [`Self::convert_bytes_with`] package-conversion core.
    pub fn convert_bytes(
        input_zip: &[u8],
        format: &str,
        helper: &OpenCC,
        config: &str,
        punctuation: bool,
        keep_font: bool,
    ) -> io::Result<(Vec<u8>, usize)> {
        let text_converter = |text: &str| helper.convert(text, config, punctuation);
        Self::convert_bytes_with(input_zip, format, keep_font, &text_converter)
    }

    /// Convert a ZIP-based Office / EPUB document entirely in memory using a
    /// caller-supplied text transformation.
    ///
    /// This is the conversion-policy-independent core used by WASM pipeline
    /// APIs. The package layer never inspects how `text_converter` produces its
    /// output, so callers may compose normalization, OpenCC conversion, DeToFu,
    /// or other text processing without coupling those policies to Office/EPUB
    /// mechanics.
    ///
    /// Non-target entries are raw-copied where possible. Only selected
    /// XML/XHTML parts are materialized as UTF-8 text. The rebuilt package is
    /// validated before being returned.
    pub(crate) fn convert_bytes_with<F>(
        input_zip: &[u8],
        format: &str,
        keep_font: bool,
        text_converter: &F,
    ) -> io::Result<(Vec<u8>, usize)>
    where
        F: Fn(&str) -> String,
    {
        Self::validate_input_zip(input_zip)?;
        let format = Self::normalize_format(format)?;
        let reader = Cursor::new(input_zip);

        let out_cursor = Cursor::new(Vec::<u8>::new());
        let mut z_out = ZipWriter::new(out_cursor);

        let result = Self::convert_zip_stream(
            reader,
            &mut z_out,
            &format,
            keep_font,
            &TextConverter::new(text_converter),
        );
        let (out_cursor, converted_count) = z_out.finish_after(result)?;
        let out_bytes = out_cursor.into_inner();
        Self::validate_zip_bytes(&out_bytes)?;
        Ok((out_bytes, converted_count))
    }

    /// Convert an Office / EPUB document from an input file path to an output file path using OpenCC.
    ///
    /// This native-only legacy wrapper is retained for compatibility. It adapts
    /// `OpenCC::convert` to [`Self::convert_path_stream_with`].
    #[cfg(not(target_arch = "wasm32"))]
    pub fn convert_path_stream(
        input_path: &str,
        output_path: &str,
        format: &str,
        helper: &OpenCC,
        config: &str,
        punctuation: bool,
        keep_font: bool,
    ) -> io::Result<ConversionResult> {
        let text_converter = |text: &str| helper.convert(text, config, punctuation);
        Self::convert_path_stream_with(input_path, output_path, format, keep_font, &text_converter)
    }

    /// Convert an Office / EPUB document from an input file path to an output
    /// file path using a caller-supplied text transformation.
    ///
    /// Native file I/O remains streaming and shares exactly the same package
    /// engine as [`Self::convert_bytes_with`].
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn convert_path_stream_with<F>(
        input_path: &str,
        output_path: &str,
        format: &str,
        keep_font: bool,
        text_converter: &F,
    ) -> io::Result<ConversionResult>
    where
        F: Fn(&str) -> String,
    {
        let format = Self::normalize_format(format)?;
        let in_path_abs = Path::new(input_path)
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from(input_path));
        let out_path = Path::new(output_path);

        let out_path_abs = out_path
            .canonicalize()
            .unwrap_or_else(|_| out_path.to_path_buf());

        if out_path_abs == in_path_abs {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "output_path must differ from input_path",
            ));
        }

        replace_with_temp(out_path, |zip_writer| {
            let file = File::open(input_path)?;
            let reader = BufReader::new(file);

            Self::convert_zip_stream(
                reader,
                zip_writer,
                &format,
                keep_font,
                &TextConverter::new(text_converter),
            )?;

            Ok(())
        })?;

        Ok(ConversionResult {
            success: true,
            message: "✅ Conversion completed.".into(),
        })
    }

    /// Single-source-of-truth ZIP-to-ZIP conversion engine.
    ///
    /// `R` and `W` abstract the storage backend. WASM uses cursors over memory,
    /// while native file conversion uses buffered file input and a file-backed ZIP
    /// writer. Only target XML/XHTML entries are decoded and materialized as text.
    fn convert_zip_stream<R, W, F>(
        reader: R,
        z_out: &mut ZipWriter<W>,
        format: &str,
        keep_font: bool,
        text_converter: &TextConverter<F>,
    ) -> io::Result<usize>
    where
        R: Read + Seek,
        W: Write + Seek,
        F: Fn(&str) -> String,
    {
        let mut zin = ZipArchive::new(reader)?;
        let mut converted_count = 0;

        // -----------------------------
        // EPUB: write `mimetype` first
        // -----------------------------
        let mut mimetype_index: Option<usize> = None;
        if format.eq_ignore_ascii_case("epub") {
            mimetype_index = Self::find_mimetype_index(&mut zin)?;
            if mimetype_index.is_none() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "EPUB is missing required mimetype entry",
                ));
            }

            if let Some(mi) = mimetype_index {
                let mut entry = zin.by_index(mi)?;
                let name = entry.name().replace('\\', "/");

                if Self::is_unsafe_zip_name(&name) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("Unsafe ZIP entry path: {name}"),
                    ));
                }

                if entry.is_dir() || name != "mimetype" {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "EPUB mimetype entry must be a regular file named 'mimetype'",
                    ));
                }

                let mut buf = Vec::new();
                entry.read_to_end(&mut buf)?;

                let opts: FileOptions<'_, ExtendedFileOptions> =
                    FileOptions::default().compression_method(CompressionMethod::Stored);

                z_out.start_file("mimetype", opts)?;
                z_out.write_all(&buf)?;
            }
        }

        // -----------------------------
        // Write all other entries
        // -----------------------------
        for i in 0..zin.len() {
            if format.eq_ignore_ascii_case("epub") && mimetype_index == Some(i) {
                continue;
            }

            let mut entry = zin.by_index(i)?;
            let name = entry.name().replace('\\', "/");

            if Self::is_unsafe_zip_name(&name) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Unsafe ZIP entry path: {name}"),
                ));
            }

            if entry.is_dir() || name.ends_with('/') {
                let opts: FileOptions<'_, ExtendedFileOptions> =
                    FileOptions::default().compression_method(CompressionMethod::Stored);
                z_out.add_directory(name, opts)?;
                continue;
            }

            if Self::is_target_entry(format, &name) {
                let mut content = String::new();
                entry.read_to_string(&mut content)?;

                let converted =
                    Self::convert_text_entry(content, format, &name, keep_font, text_converter);

                let opts: FileOptions<'_, ExtendedFileOptions> =
                    FileOptions::default().compression_method(CompressionMethod::Deflated);

                z_out.start_file(name, opts)?;
                z_out.write_all(converted.as_bytes())?;
                converted_count += 1;
            } else {
                z_out.raw_copy_file(entry)?;
            }
        }

        if converted_count == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("No valid XML/XHTML fragments were converted for format '{format}'."),
            ));
        }

        Ok(converted_count)
    }

    /// Convert one selected XML/XHTML entry while protecting font declarations
    /// when requested.
    ///
    /// XLSX worksheet parts are intentionally handled narrowly: only inline-string
    /// text nodes are converted, so formulas and unrelated worksheet metadata remain
    /// untouched. Font masking is therefore limited to `sharedStrings.xml` for XLSX.
    fn convert_text_entry<F>(
        mut content: String,
        format: &str,
        name: &str,
        keep_font: bool,
        text_converter: &TextConverter<F>,
    ) -> String
    where
        F: Fn(&str) -> String,
    {
        let mut font_map = HashMap::new();
        let is_xlsx = format.eq_ignore_ascii_case("xlsx");
        let should_mask_fonts = keep_font && (!is_xlsx || Self::is_xlsx_shared_strings(name));

        if should_mask_fonts {
            Self::mask_font(&mut content, format, &mut font_map);
        }

        let converted = if is_xlsx {
            Self::convert_xlsx_entry(&content, name, text_converter)
        } else {
            text_converter.convert(&content)
        };

        Self::restore_fonts(converted, &font_map)
    }

    /// Restore markers in the converted text without rescanning inserted fonts.
    fn restore_fonts(converted: String, font_map: &HashMap<String, String>) -> String {
        if font_map.is_empty() {
            return converted;
        }

        const PREFIX: &str = "__F_O_N_T_";
        let mut restored = String::with_capacity(converted.len());
        let mut cursor = 0;
        while let Some(offset) = converted[cursor..].find(PREFIX) {
            let start = cursor + offset;
            restored.push_str(&converted[cursor..start]);
            let prefix_end = start + PREFIX.len();
            let replacement = converted[prefix_end..].find("__").and_then(|offset| {
                let end = prefix_end + offset + 2;
                font_map.get(&converted[start..end]).map(|font| (end, font))
            });
            if let Some((end, font)) = replacement {
                restored.push_str(font);
                cursor = end;
            } else {
                // Preserve unknown/incomplete markers and still find later known ones.
                restored.push_str(PREFIX);
                cursor = prefix_end;
            }
        }
        restored.push_str(&converted[cursor..]);
        restored
    }

    fn validate_input_zip(input_zip: &[u8]) -> io::Result<()> {
        if input_zip.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "input ZIP bytes must not be empty",
            ));
        }
        Ok(())
    }

    fn normalize_format(format: &str) -> io::Result<String> {
        let normalized = format.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "format must not be empty",
            ));
        }

        if !Self::is_supported_format(&normalized) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Unsupported Office/EPUB format: '{format}'."),
            ));
        }

        Ok(normalized)
    }

    fn is_supported_format(format: &str) -> bool {
        matches!(
            format,
            "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp" | "epub"
        )
    }

    fn validate_zip_bytes(bytes: &[u8]) -> io::Result<()> {
        let cursor = Cursor::new(bytes);
        let mut archive = ZipArchive::new(cursor)?;

        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            if !entry.is_dir() {
                io::copy(&mut entry, &mut io::sink())?;
            }
        }

        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn validate_zip_file(path: &Path) -> io::Result<()> {
        let file = File::open(path)?;
        let reader = BufReader::new(file);
        let mut archive = ZipArchive::new(reader)?;

        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            if !entry.is_dir() {
                io::copy(&mut entry, &mut io::sink())?;
            }
        }

        Ok(())
    }

    /// Determine whether a ZIP entry contains text that should be converted for
    /// the requested format. Entry matching is case-insensitive and uses normalized
    /// forward slashes.
    ///
    /// PPTX intentionally includes visible slide text plus notes, slide masters,
    /// slide layouts, and comments. Relationship parts and unrelated package XML
    /// remain untouched.
    fn is_target_entry(format: &str, name: &str) -> bool {
        let normalized = name.replace('\\', "/");
        let lower = normalized.to_ascii_lowercase();

        match format {
            "docx" => lower == "word/document.xml",
            "xlsx" => {
                lower == "xl/sharedstrings.xml"
                    || (lower.starts_with("xl/worksheets/") && lower.ends_with(".xml"))
            }
            "pptx" => {
                if !lower.starts_with("ppt/") || !lower.ends_with(".xml") {
                    return false;
                }

                lower.starts_with("ppt/slides/")
                    || lower.starts_with("ppt/notesslides/")
                    || lower.starts_with("ppt/slidemasters/")
                    || lower.starts_with("ppt/slidelayouts/")
                    || lower.starts_with("ppt/comments/")
                    || lower == "ppt/commentauthors.xml"
            }
            "odt" | "ods" | "odp" => lower == "content.xml",
            "epub" => {
                lower.ends_with(".xhtml")
                    || lower.ends_with(".opf")
                    || lower.ends_with(".ncx")
                    || lower.ends_with(".html")
            }
            _ => false,
        }
    }

    #[inline]
    fn is_xlsx_shared_strings(name: &str) -> bool {
        name.eq_ignore_ascii_case("xl/sharedStrings.xml")
    }

    #[inline]
    fn is_xlsx_worksheet(name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        lower.starts_with("xl/worksheets/") && lower.ends_with(".xml")
    }

    /// Convert a single XLSX entry using narrow rules:
    /// - sharedStrings.xml => whole-file conversion
    /// - worksheet XML => only inline-string cell text nodes
    /// - other XML => unchanged
    fn convert_xlsx_entry<F>(content: &str, name: &str, text_converter: &TextConverter<F>) -> String
    where
        F: Fn(&str) -> String,
    {
        if Self::is_xlsx_shared_strings(name) {
            return text_converter.convert(content);
        }

        if Self::is_xlsx_worksheet(name) {
            return XLSX_PATTERNS.with(|patterns| {
                patterns
                    .any_cell
                    .replace_all(content, |cell_caps: &Captures| {
                        let cell_xml = cell_caps.get(0).map(|m| m.as_str()).unwrap_or_default();

                        if !Self::is_inline_string_cell(cell_xml) {
                            return cell_xml.to_owned();
                        }

                        patterns
                            .text_node
                            .replace_all(cell_xml, |text_caps: &Captures| {
                                let open_tag =
                                    text_caps.get(1).map(|m| m.as_str()).unwrap_or_default();
                                let inner_text =
                                    text_caps.get(2).map(|m| m.as_str()).unwrap_or_default();
                                let close_tag =
                                    text_caps.get(3).map(|m| m.as_str()).unwrap_or_default();

                                if inner_text.is_empty() {
                                    return text_caps
                                        .get(0)
                                        .map(|m| m.as_str().to_owned())
                                        .unwrap_or_default();
                                }

                                let converted = text_converter.convert(inner_text);
                                let mut out = String::with_capacity(
                                    open_tag.len() + converted.len() + close_tag.len(),
                                );
                                out.push_str(open_tag);
                                out.push_str(&converted);
                                out.push_str(close_tag);
                                out
                            })
                            .into_owned()
                    })
                    .into_owned()
            });
        }

        content.to_owned()
    }

    /// Find the ZIP entry index for `mimetype` (EPUB), if present.
    fn find_mimetype_index<R: Read + Seek>(zin: &mut ZipArchive<R>) -> io::Result<Option<usize>> {
        for i in 0..zin.len() {
            let entry = zin.by_index(i)?;
            let name = entry.name().replace('\\', "/");

            if Self::is_unsafe_zip_name(&name) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Unsafe ZIP entry path: {name}"),
                ));
            }

            if name == "mimetype" {
                return Ok(Some(i));
            }
        }
        Ok(None)
    }

    /// Detect unsafe ZIP entry names, including Windows drive-relative paths and ADS.
    fn is_unsafe_zip_name(name: &str) -> bool {
        crate::zip::unsafe_path(name)
    }

    /// Replace font declarations with markers, storing originals in `font_map`.
    fn mask_font(xml: &mut String, format: &str, font_map: &mut HashMap<String, String>) {
        FONT_PATTERNS.with(|patterns| {
            if let Some(re) = patterns.get_pattern(format) {
                let mut result_str = String::with_capacity(xml.len() + xml.len() / 10);
                let mut last_end = 0;

                for (counter, caps) in re.captures_iter(xml).enumerate() {
                    let marker = format!("__F_O_N_T_{}__", counter);
                    font_map.insert(marker.clone(), caps[2].to_string());

                    let mat = caps.get(0).unwrap();
                    result_str.push_str(&xml[last_end..mat.start()]);
                    result_str.push_str(&caps[1]);
                    result_str.push_str(&marker);

                    if caps.len() > 3 {
                        result_str.push_str(&caps[3]);
                    }

                    last_end = mat.end();
                }

                result_str.push_str(&xml[last_end..]);
                *xml = result_str;
            }
        });
    }

    #[inline]
    fn is_inline_string_cell(cell_xml: &str) -> bool {
        let Some(tag_end) = cell_xml.find('>') else {
            return false;
        };

        let open_tag = &cell_xml[..tag_end];
        open_tag.contains(r#"t="inlineStr""#) || open_tag.contains("t='inlineStr'")
    }
} // impl OfficeConverter

/* ---------- Helper Functions ---------- */

/// Owns only a file successfully created with `create_new`. Failed creation never
/// installs a guard, so a collision cannot cause another operation's file removal.
#[cfg(not(target_arch = "wasm32"))]
struct TempOutput {
    path: PathBuf,
    committed: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl TempOutput {
    fn create(final_out: &Path) -> io::Result<(Self, File)> {
        use std::collections::hash_map::RandomState;
        use std::hash::BuildHasher;
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT: AtomicU64 = AtomicU64::new(0);
        let parent = final_out
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        // RandomState supplies independently seeded names; the counter also separates
        // calls within a process. Exclusive creation, not randomness, ensures ownership.
        let random = RandomState::new();
        for _ in 0..128 {
            let nonce = random.hash_one((std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            let path = parent.join(format!(".opencc-{nonce:016x}.tmp"));
            match fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => {
                    return Ok((
                        Self {
                            path,
                            committed: false,
                        },
                        file,
                    ));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a unique output temporary file",
        ))
    }

    fn replace(&mut self, final_out: &Path) -> io::Result<()> {
        OfficeConverter::validate_zip_file(&self.path)?;
        // Unix: same-filesystem rename atomically replaces the directory entry,
        // including read-only files when directory permissions allow it.
        // Windows: std uses native replacement (MoveFileExW on Rust 1.75).
        // Read-only destinations and sharing/ACL failures propagate unchanged;
        // attributes are never cleared. No delete/copy fallback is attempted here.
        // Windows/filesystem-specific atomicity is not guaranteed. Neither this
        // renames nor ZIP validation provides power-loss durability (no fsync).
        fs::rename(&self.path, final_out)?;
        self.committed = true;
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for TempOutput {
    fn drop(&mut self) {
        if !self.committed {
            // Best effort: cleanup itself can fail if directory permissions change.
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Finish and close the ZIP before validation and replacement. Declaring the
/// guard before the writer ensures the file handle closes before cleanup on errors
/// or unwinding, including on Windows.
#[cfg(not(target_arch = "wasm32"))]
fn replace_with_temp(
    final_out: &Path,
    write_zip: impl FnOnce(&mut ZipWriter<File>) -> io::Result<()>,
) -> io::Result<()> {
    let (mut guard, zip_file) = TempOutput::create(final_out)?;
    {
        let mut zw = ZipWriter::new(zip_file);
        let result = write_zip(&mut zw);
        drop(zw.finish_after(result)?);
    }
    guard.replace(final_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_restoration_known_markers() {
        let fonts = HashMap::from([
            ("__F_O_N_T_0__".to_owned(), "宋体".to_owned()),
            ("__F_O_N_T_10__".to_owned(), "Arial".to_owned()),
        ]);
        assert_eq!(
            OfficeConverter::restore_fonts(
                "前__F_O_N_T_10____F_O_N_T_0__ / __F_O_N_T_0__后".to_owned(),
                &fonts,
            ),
            "前Arial宋体 / 宋体后"
        );
    }

    #[test]
    fn font_restoration_preserves_unknown_and_incomplete_markers() {
        let fonts = HashMap::from([("__F_O_N_T_0__".to_owned(), "宋体".to_owned())]);
        let input = "__F_O_N_T_99__ __F_O_N_T_bad__F_O_N_T_0__ __F_O_N_T___F_O_N_T_0__ __F_O_N_T_";
        assert_eq!(
            OfficeConverter::restore_fonts(input.to_owned(), &fonts),
            "__F_O_N_T_99__ __F_O_N_T_bad宋体 __F_O_N_T_宋体 __F_O_N_T_"
        );
        assert_eq!(
            OfficeConverter::restore_fonts(input.to_owned(), &HashMap::new()),
            input
        );
        assert_eq!(OfficeConverter::restore_fonts(String::new(), &fonts), "");
        assert_eq!(
            OfficeConverter::restore_fonts("普通文本".to_owned(), &fonts),
            "普通文本"
        );
    }

    #[test]
    fn font_restoration_is_nonrecursive() {
        let fonts = HashMap::from([
            ("__F_O_N_T_0__".to_owned(), "__F_O_N_T_1__".to_owned()),
            ("__F_O_N_T_1__".to_owned(), "__F_O_N_T_0__".to_owned()),
        ]);
        assert_eq!(
            OfficeConverter::restore_fonts("__F_O_N_T_0____F_O_N_T_1__".to_owned(), &fonts),
            "__F_O_N_T_1____F_O_N_T_0__"
        );
    }
    use crate::zip::{
        CompressionMethod, ZipArchive, ZipWriter,
        write::{ExtendedFileOptions, FileOptions},
    };
    use std::io::Cursor;

    #[cfg(not(target_arch = "wasm32"))]
    mod native_output {
        use super::*;
        struct TestDirectory(PathBuf);

        impl TestDirectory {
            fn new() -> Self {
                use std::collections::hash_map::RandomState;
                use std::hash::BuildHasher;
                loop {
                    let path = std::env::temp_dir().join(format!(
                        "opencc-output-test-{:016x}",
                        RandomState::new().hash_one(std::process::id())
                    ));
                    match fs::create_dir(&path) {
                        Ok(()) => return Self(path),
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                        Err(e) => panic!("create test directory: {e}"),
                    }
                }
            }

            fn assert_entries(&self, expected: usize) {
                assert_eq!(fs::read_dir(&self.0).unwrap().count(), expected);
            }
        }

        impl Drop for TestDirectory {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        fn write_test_zip(writer: &mut ZipWriter<File>) -> io::Result<()> {
            let options: FileOptions<'_, ExtendedFileOptions> = FileOptions::default();
            writer.start_file("word/document.xml", options)?;
            writer.write_all(b"converted")
        }

        #[test]
        fn header_mismatch_in_target_or_raw_asset_preserves_output() {
            let dir = TestDirectory::new();
            let input_path = dir.0.join("input.docx");
            let output_path = dir.0.join("output.docx");
            let converter = |text: &str| text.to_owned();
            for malformed_name in [
                b"word/document.xml".as_slice(),
                b"assets/image.bin".as_slice(),
            ] {
                let mut input = make_zip(&[
                    ("word/document.xml", b"<t>text</t>"),
                    ("assets/image.bin", b"inert"),
                ]);
                let name = input
                    .windows(malformed_name.len())
                    .position(|v| v == malformed_name)
                    .unwrap();
                input[name] = b'x';
                assert!(
                    OfficeConverter::convert_bytes_with(&input, "docx", false, &converter).is_err()
                );
                fs::write(&input_path, &input).unwrap();
                for existing in [false, true] {
                    if existing {
                        fs::write(&output_path, b"original destination").unwrap();
                    }
                    assert!(
                        OfficeConverter::convert_path_stream_with(
                            input_path.to_str().unwrap(),
                            output_path.to_str().unwrap(),
                            "docx",
                            false,
                            &converter,
                        )
                        .is_err()
                    );
                    if existing {
                        assert_eq!(fs::read(&output_path).unwrap(), b"original destination");
                        fs::remove_file(&output_path).unwrap();
                    } else {
                        assert!(!output_path.exists());
                    }
                    dir.assert_entries(1);
                }
            }
        }

        #[test]
        fn path_conversion_creates_and_replaces_destination() {
            let dir = TestDirectory::new();
            let input = dir.0.join("input.docx");
            let output = dir.0.join("output.docx");
            fs::write(&input, make_zip(&[("word/document.xml", b"original")])).unwrap();
            let converter = |text: &str| text.replace("original", "converted");
            for _ in 0..2 {
                OfficeConverter::convert_path_stream_with(
                    input.to_str().unwrap(),
                    output.to_str().unwrap(),
                    "docx",
                    false,
                    &converter,
                )
                .unwrap();
                assert_eq!(
                    read_zip_entry(&fs::read(&output).unwrap(), "word/document.xml"),
                    "converted"
                );
                dir.assert_entries(2);
                fs::write(&output, b"old destination").unwrap();
            }
        }

        #[test]
        fn zip_generation_failure_preserves_destination_and_cleans_temp() {
            let dir = TestDirectory::new();
            let output = dir.0.join("output.docx");
            fs::write(&output, b"original").unwrap();
            let error = replace_with_temp(&output, |writer| {
                write_test_zip(writer)?;
                Err(io::Error::other(
                    "injected write failure",
                ))
            })
            .unwrap_err();
            assert!(error.to_string().contains("injected write failure"));
            assert_eq!(fs::read(&output).unwrap(), b"original");
            dir.assert_entries(1);
        }

        #[test]
        fn invalid_temp_zip_preserves_destination_and_cleans_temp() {
            let dir = TestDirectory::new();
            let output = dir.0.join("output.docx");
            fs::write(&output, b"original").unwrap();
            let temp_path;
            {
                let (mut guard, mut file) = TempOutput::create(&output).unwrap();
                temp_path = guard.path.clone();
                file.write_all(b"invalid ZIP").unwrap();
                drop(file);
                assert!(guard.replace(&output).is_err());
                assert!(!guard.committed);
            }
            assert!(!temp_path.exists());
            assert_eq!(fs::read(&output).unwrap(), b"original");
            dir.assert_entries(1);
        }

        #[test]
        fn replacement_failure_preserves_destination_and_cleans_temp() {
            let dir = TestDirectory::new();
            let output = dir.0.join("output.docx");
            fs::create_dir(&output).unwrap();
            fs::write(output.join("original"), b"original").unwrap();
            assert!(replace_with_temp(&output, write_test_zip).is_err());
            assert_eq!(fs::read(output.join("original")).unwrap(), b"original");
            dir.assert_entries(1);
        }

        #[test]
        fn concurrent_temp_files_are_exclusive_and_owned() {
            let dir = TestDirectory::new();
            let output = dir.0.join("output.docx");
            // Keep all guards alive until every thread has allocated its file.
            let barrier = std::sync::Barrier::new(16);
            let paths = std::thread::scope(|scope| {
                let handles: Vec<_> = (0..16)
                    .map(|_| {
                        scope.spawn(|| {
                            let (guard, mut file) = TempOutput::create(&output).unwrap();
                            let path = guard.path.clone();
                            assert_eq!(path.parent(), output.parent());
                            file.write_all(path.to_str().unwrap().as_bytes()).unwrap();
                            barrier.wait();
                            assert_eq!(fs::read(&path).unwrap(), path.to_str().unwrap().as_bytes());
                            drop(file);
                            drop(guard);
                            path
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().unwrap())
                    .collect::<std::collections::HashSet<_>>()
            });
            assert_eq!(paths.len(), 16);
            dir.assert_entries(0);
        }

        #[test]
        fn generation_panic_cleans_temp_and_preserves_destination() {
            let dir = TestDirectory::new();
            let output = dir.0.join("output.docx");
            fs::write(&output, b"original").unwrap();
            assert!(
                std::panic::catch_unwind(|| {
                    let _ = replace_with_temp(&output, |_| panic!("injected panic"));
                })
                .is_err()
            );
            assert_eq!(fs::read(&output).unwrap(), b"original");
            dir.assert_entries(1);
        }

        #[test]
        fn path_conversion_rejects_same_file() {
            let dir = TestDirectory::new();
            let input = dir.0.join("input.docx");
            let original = make_zip(&[("word/document.xml", b"original")]);
            fs::write(&input, &original).unwrap();
            let alias = dir.0.join(".").join("input.docx");
            let converter = |text: &str| text.to_owned();
            for output in [&input, &alias] {
                let result = OfficeConverter::convert_path_stream_with(
                    input.to_str().unwrap(),
                    output.to_str().unwrap(),
                    "docx",
                    false,
                    &converter,
                );
                assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::InvalidInput));
            }
            assert_eq!(fs::read(&input).unwrap(), original);
            dir.assert_entries(1);
        }

        #[cfg(windows)]
        #[test]
        fn windows_readonly_destination_is_preserved() {
            let dir = TestDirectory::new();
            let output = dir.0.join("output.docx");
            fs::write(&output, b"original").unwrap();
            let original_permissions = fs::metadata(&output).unwrap().permissions();
            let mut permissions = original_permissions.clone();
            permissions.set_readonly(true);
            fs::set_permissions(&output, permissions).unwrap();
            let result = replace_with_temp(&output, write_test_zip);
            let still_readonly = fs::metadata(&output).unwrap().permissions().readonly();
            fs::set_permissions(&output, original_permissions).unwrap();
            assert!(result.is_err());
            assert!(still_readonly);
            assert_eq!(fs::read(&output).unwrap(), b"original");
            dir.assert_entries(1);
        }

        #[cfg(windows)]
        #[test]
        fn windows_sharing_failure_preserves_destination() {
            use std::os::windows::fs::OpenOptionsExt;
            let dir = TestDirectory::new();
            let output = dir.0.join("output.docx");
            fs::write(&output, b"original").unwrap();
            let locked = fs::OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(&output)
                .unwrap();
            assert!(replace_with_temp(&output, write_test_zip).is_err());
            assert_eq!(fs::read(&output).unwrap(), b"original");
            drop(locked);
            dir.assert_entries(1);
        }

        #[cfg(unix)]
        #[test]
        fn unix_readonly_file_can_be_replaced_without_modifying_old_inode() {
            use std::os::unix::fs::PermissionsExt;
            let dir = TestDirectory::new();
            let output = dir.0.join("output.docx");
            let alias = dir.0.join("old-inode");
            fs::write(&output, b"original").unwrap();
            fs::hard_link(&output, &alias).unwrap();
            fs::set_permissions(&output, fs::Permissions::from_mode(0o444)).unwrap();
            replace_with_temp(&output, write_test_zip).unwrap();
            assert_eq!(fs::read(&alias).unwrap(), b"original");
            assert_eq!(
                fs::metadata(&alias).unwrap().permissions().mode() & 0o777,
                0o444
            );
            OfficeConverter::validate_zip_file(&output).unwrap();
            dir.assert_entries(2);
        }
    }

    #[test]
    fn all_document_formats_rebuild_and_validate_with_raw_assets() {
        for (format, part) in [
            ("docx", "word/document.xml"),
            ("xlsx", "xl/sharedStrings.xml"),
            ("pptx", "ppt/slides/slide1.xml"),
            ("odt", "content.xml"),
            ("ods", "content.xml"),
            ("odp", "content.xml"),
            ("epub", "OEBPS/chapter.xhtml"),
        ] {
            let mut entries = vec![
                (part, "<t>汉语</t>".as_bytes()),
                ("assets/image.bin", &b"inert binary\0data"[..]),
            ];
            if format == "epub" {
                entries.push(("mimetype", b"application/epub+zip"));
            }
            let input = make_zip(&entries);
            let converter = |text: &str| text.replace("汉语", "漢語");
            let (output, count) =
                OfficeConverter::convert_bytes_with(&input, format, true, &converter).unwrap();
            assert_eq!(count, 1, "{format}");
            assert_eq!(read_zip_entry(&output, part), "<t>漢語</t>");
            assert_eq!(
                read_zip_entry(&output, "assets/image.bin"),
                "inert binary\0data"
            );
            let mut rebuilt = ZipArchive::new(Cursor::new(&output)).unwrap();
            for i in 0..rebuilt.len() {
                io::copy(&mut rebuilt.by_index(i).unwrap(), &mut io::sink()).unwrap();
            }
            if format == "epub" {
                let first = rebuilt.by_index(0).unwrap();
                assert_eq!(first.name(), "mimetype");
                assert_eq!(first.compression(), CompressionMethod::Stored);
            }
        }
    }

    #[test]
    fn portable_unsafe_paths_are_rejected() {
        let converter = |text: &str| text.to_owned();
        for name in [
            "../outside",
            "a/../../outside",
            "a\\..\\outside",
            "/rooted",
            "\\rooted",
            "C:/absolute",
            "C:relative",
            "safe:stream",
            "nul\0suffix",
            "//server/share",
        ] {
            assert!(OfficeConverter::is_unsafe_zip_name(name), "{name:?}");
            let input = make_zip(&[("word/document.xml", b"<t>text</t>"), (name, b"inert")]);
            let error = OfficeConverter::convert_bytes_with(&input, "docx", false, &converter)
                .expect_err("unsafe archive path must fail conversion");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{name:?}");
            assert!(
                error.to_string().contains("Unsafe ZIP entry path"),
                "{name:?}"
            );
        }
    }

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut input_cursor = Cursor::new(Vec::<u8>::new());
        {
            let mut zip = ZipWriter::new(&mut input_cursor);
            let opts: FileOptions<'_, ExtendedFileOptions> =
                FileOptions::default().compression_method(CompressionMethod::Deflated);

            for (name, bytes) in entries {
                zip.start_file(*name, opts.clone()).unwrap();
                zip.write_all(bytes).unwrap();
            }

            zip.finish().unwrap();
        }
        input_cursor.into_inner()
    }

    fn read_zip_entry(zip_bytes: &[u8], name: &str) -> String {
        let cursor = Cursor::new(zip_bytes);
        let mut zip = ZipArchive::new(cursor).expect("ZIP archive should be readable");
        let mut entry = zip.by_name(name).expect("ZIP entry should exist");
        let mut content = String::new();
        entry
            .read_to_string(&mut content)
            .expect("ZIP entry should be UTF-8 text");
        content
    }

    #[test]
    fn test_convert_bytes_rejects_empty_input() {
        let opencc = OpenCC::new_embedded();
        let err = OfficeConverter::convert_bytes(&[], "docx", &opencc, "s2t", true, true)
            .expect_err("empty input must be rejected");

        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(err.to_string().contains("must not be empty"));
    }

    #[test]
    fn test_convert_bytes_rejects_invalid_zip() {
        let opencc = OpenCC::new_embedded();
        let err = OfficeConverter::convert_bytes(b"not a zip", "docx", &opencc, "s2t", true, true)
            .expect_err("invalid ZIP input must be rejected");

        assert_ne!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn test_convert_bytes_rejects_unsupported_format() {
        let opencc = OpenCC::new_embedded();
        let zip = make_zip(&[(
            "word/document.xml",
            "<w:document>汉语</w:document>".as_bytes(),
        )]);
        let err = OfficeConverter::convert_bytes(&zip, "pdf", &opencc, "s2t", true, true)
            .expect_err("unsupported format must be rejected");

        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(err.to_string().contains("Unsupported Office/EPUB format"));
    }

    #[test]
    fn test_convert_bytes_rejects_zip_with_no_target_fragments() {
        let opencc = OpenCC::new_embedded();
        let zip = make_zip(&[("docProps/core.xml", "<root>汉语</root>".as_bytes())]);
        let err = OfficeConverter::convert_bytes(&zip, "docx", &opencc, "s2t", true, true)
            .expect_err("ZIP without target XML must be rejected");

        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("No valid XML/XHTML fragments"));
    }

    #[test]
    fn test_convert_bytes_rejects_epub_without_mimetype() {
        let opencc = OpenCC::new_embedded();
        let zip = make_zip(&[(
            "OEBPS/content.xhtml",
            "<html><body>汉语</body></html>".as_bytes(),
        )]);
        let err = OfficeConverter::convert_bytes(&zip, "epub", &opencc, "s2t", true, true)
            .expect_err("EPUB without mimetype must be rejected");

        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("mimetype"));
    }

    #[test]
    fn test_convert_bytes_xlsx_inline_string_cells() {
        let mut input_cursor = Cursor::new(Vec::<u8>::new());
        {
            let mut zip = ZipWriter::new(&mut input_cursor);
            let opts: FileOptions<'_, ExtendedFileOptions> =
                FileOptions::default().compression_method(CompressionMethod::Deflated);

            zip.start_file("[Content_Types].xml", opts.clone()).unwrap();
            zip.write_all(br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"></Types>"#)
                .unwrap();

            zip.start_file("xl/worksheets/sheet1.xml", opts).unwrap();
            zip.write_all("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetData><row r=\"1\"><c r=\"A1\" t=\"inlineStr\"><is><t>汉语</t></is></c></row></sheetData></worksheet>".as_bytes())
                .unwrap();

            zip.finish().unwrap();
        }

        let opencc = OpenCC::new_embedded();

        let (out_bytes, converted_count) = OfficeConverter::convert_bytes(
            input_cursor.get_ref(),
            "xlsx",
            &opencc,
            "s2t",
            true,
            true,
        )
        .expect("convert_bytes failed");

        assert_eq!(
            converted_count, 1,
            "Expected the worksheet inline-string XML to be converted"
        );

        let cursor = Cursor::new(out_bytes);
        let mut zip = ZipArchive::new(cursor).expect("Output is not a valid ZIP archive");
        let mut sheet = zip
            .by_name("xl/worksheets/sheet1.xml")
            .expect("Converted xlsx is missing xl/worksheets/sheet1.xml");
        let mut content = String::new();
        sheet.read_to_string(&mut content).unwrap();

        assert!(
            content.contains("漢語"),
            "Expected inline string content to be converted, got: {content}"
        );
    }

    #[test]
    fn test_convert_bytes_xlsx_formula_untouched() {
        let mut input_cursor = Cursor::new(Vec::<u8>::new());
        {
            let mut zip = ZipWriter::new(&mut input_cursor);
            let opts: FileOptions<'_, ExtendedFileOptions> =
                FileOptions::default().compression_method(CompressionMethod::Deflated);

            zip.start_file("[Content_Types].xml", opts.clone()).unwrap();
            zip.write_all(br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"></Types>"#)
                .unwrap();

            zip.start_file("xl/worksheets/sheet1.xml", opts).unwrap();
            zip.write_all(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
                 <worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
                 <sheetData><row r=\"1\">\
                 <c r=\"A1\" t=\"inlineStr\"><is><t>汉语</t></is></c>\
                 <c r=\"B1\"><f>CONCAT(\"汉语\", \"A\")</f></c>\
                 </row></sheetData></worksheet>"
                    .as_bytes(),
            )
            .unwrap();

            zip.finish().unwrap();
        }

        let opencc = OpenCC::new_embedded();

        let (out_bytes, _) = OfficeConverter::convert_bytes(
            input_cursor.get_ref(),
            "xlsx",
            &opencc,
            "s2t",
            true,
            true,
        )
        .expect("convert_bytes failed");

        let cursor = Cursor::new(out_bytes);
        let mut zip = ZipArchive::new(cursor).expect("Output is not a valid ZIP archive");
        let mut sheet = zip
            .by_name("xl/worksheets/sheet1.xml")
            .expect("Converted xlsx is missing xl/worksheets/sheet1.xml");
        let mut content = String::new();
        sheet.read_to_string(&mut content).unwrap();

        assert!(content.contains("漢語"));
        assert!(content.contains(r#"<f>CONCAT("汉语", "A")</f>"#));
    }

    #[test]
    fn test_convert_bytes_pptx_extended_text_parts() {
        let entries: [(&str, &[u8]); 8] = [
            (
                "ppt/slides/slide1.xml",
                b"<a:t>\xE6\xB1\x89\xE8\xAF\xAD</a:t>",
            ),
            (
                "ppt/notesSlides/notesSlide1.xml",
                b"<a:t>\xE6\xB1\x89\xE8\xAF\xAD</a:t>",
            ),
            (
                "ppt/slideMasters/slideMaster1.xml",
                b"<a:t>\xE6\xB1\x89\xE8\xAF\xAD</a:t>",
            ),
            (
                "ppt/slideLayouts/slideLayout1.xml",
                b"<a:t>\xE6\xB1\x89\xE8\xAF\xAD</a:t>",
            ),
            (
                "ppt/comments/comment1.xml",
                b"<a:t>\xE6\xB1\x89\xE8\xAF\xAD</a:t>",
            ),
            (
                "ppt/commentAuthors.xml",
                b"<a:t>\xE6\xB1\x89\xE8\xAF\xAD</a:t>",
            ),
            (
                "ppt/theme/theme1.xml",
                b"<a:t>\xE6\xB1\x89\xE8\xAF\xAD</a:t>",
            ),
            (
                "ppt/slides/_rels/slide1.xml.rels",
                b"<Relationship Target=\"\xE6\xB1\x89\xE8\xAF\xAD\"/>",
            ),
        ];
        let input = make_zip(&entries);
        let opencc = OpenCC::new_embedded();

        let (output, converted_count) =
            OfficeConverter::convert_bytes(&input, "pptx", &opencc, "s2t", false, true)
                .expect("PPTX byte conversion should succeed");

        assert_eq!(converted_count, 6);

        for name in [
            "ppt/slides/slide1.xml",
            "ppt/notesSlides/notesSlide1.xml",
            "ppt/slideMasters/slideMaster1.xml",
            "ppt/slideLayouts/slideLayout1.xml",
            "ppt/comments/comment1.xml",
            "ppt/commentAuthors.xml",
        ] {
            assert!(
                read_zip_entry(&output, name).contains("漢語"),
                "expected converted text in {name}"
            );
        }

        assert!(read_zip_entry(&output, "ppt/theme/theme1.xml").contains("汉语"));
        assert!(read_zip_entry(&output, "ppt/slides/_rels/slide1.xml.rels").contains("汉语"));
    }

    #[test]
    fn test_convert_bytes_target_matching_is_case_insensitive() {
        let input = make_zip(&[(
            "PPT/SLIDEMASTERS/SLIDEMASTER1.XML",
            "<a:t>汉语</a:t>".as_bytes(),
        )]);
        let opencc = OpenCC::new_embedded();

        let (output, converted_count) =
            OfficeConverter::convert_bytes(&input, "PPTX", &opencc, "s2t", false, false)
                .expect("case-insensitive PPTX conversion should succeed");

        assert_eq!(converted_count, 1);
        assert!(read_zip_entry(&output, "PPT/SLIDEMASTERS/SLIDEMASTER1.XML").contains("漢語"));
    }
    #[test]
    fn test_convert_bytes_with_generic_transformer() {
        let input = make_zip(&[(
            "word/document.xml",
            "<w:document>原文</w:document>".as_bytes(),
        )]);

        let transformer = |text: &str| text.replace("原文", "PIPELINE");
        let (output, converted_count) =
            OfficeConverter::convert_bytes_with(&input, "docx", false, &transformer)
                .expect("generic Office transformer should succeed");

        assert_eq!(converted_count, 1);
        assert!(read_zip_entry(&output, "word/document.xml").contains("PIPELINE"));
    }

    #[test]
    fn test_convert_bytes_legacy_matches_generic_core() {
        let input = make_zip(&[(
            "word/document.xml",
            "<w:document>汉语</w:document>".as_bytes(),
        )]);
        let opencc = OpenCC::new_embedded();

        let (legacy, legacy_count) =
            OfficeConverter::convert_bytes(&input, "docx", &opencc, "s2t", false, false)
                .expect("legacy Office API should succeed");

        let transformer = |text: &str| opencc.convert(text, "s2t", false);
        let (generic, generic_count) =
            OfficeConverter::convert_bytes_with(&input, "docx", false, &transformer)
                .expect("generic Office API should succeed");

        assert_eq!(legacy_count, generic_count);
        assert_eq!(
            read_zip_entry(&legacy, "word/document.xml"),
            read_zip_entry(&generic, "word/document.xml")
        );
    }

    #[test]
    fn test_convert_bytes_rejects_unsafe_zip_entry() {
        let input = make_zip(&[
            (
                "word/document.xml",
                "<w:document>汉语</w:document>".as_bytes(),
            ),
            ("../evil.xml", b"evil"),
        ]);
        let opencc = OpenCC::new_embedded();

        let err = OfficeConverter::convert_bytes(&input, "docx", &opencc, "s2t", false, false)
            .expect_err("unsafe ZIP entry must be rejected");

        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("Unsafe ZIP entry path"));
    }
}
