use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::core::config::{FileTypeEntry, NamingStyle, TemplateKind};
use crate::core::i18n::Lang;
use crate::core::naming::{base_stem_for_lang, candidate_filename};

/// Stream custom files directly into the same private stage as generated formats.
fn write_template(
    output: &mut fs::File,
    entry: &FileTypeEntry,
    custom_templates_dir: &Path,
) -> Result<(), String> {
    let payload = match entry.template_kind {
        TemplateKind::Empty => Vec::new(),
        TemplateKind::Rtf => MINIMAL_RTF.as_bytes().to_vec(),
        TemplateKind::Html => MINIMAL_HTML.as_bytes().to_vec(),
        TemplateKind::Json => b"{\n  \n}\n".to_vec(),
        TemplateKind::Xml => {
            b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<root>\n</root>\n".to_vec()
        }
        TemplateKind::Svg => MINIMAL_SVG.as_bytes().to_vec(),
        TemplateKind::Shell => b"#!/usr/bin/env bash\nset -euo pipefail\n\n".to_vec(),
        TemplateKind::Drawio => MINIMAL_DRAWIO.as_bytes().to_vec(),
        TemplateKind::Docx => build_minimal_docx(),
        TemplateKind::Xlsx => build_minimal_xlsx(),
        TemplateKind::Pptx => build_minimal_pptx(),
        TemplateKind::CustomFile => {
            if let Some(ref filename) = entry.custom_template_filename {
                let safe_name = Path::new(filename)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| "自定义模板文件名无效".to_string())?;
                let path = custom_templates_dir.join(safe_name);
                use std::os::unix::fs::OpenOptionsExt;
                let mut src = OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(&path)
                    .map_err(|e| format!("读取自定义模板 {} 失败: {e}", path.display()))?;
                let meta = src.metadata().map_err(|e| e.to_string())?;
                if !meta.is_file() {
                    return Err("自定义模板需要普通文件".into());
                }
                let copied = std::io::copy(&mut src, output).map_err(|e| e.to_string())?;
                if copied != meta.len() {
                    return Err("复制期间模板发生更改".into());
                }
            }
            return Ok(());
        }
    };
    output.write_all(&payload).map_err(|e| e.to_string())
}

/// The template belongs to its pending configuration transaction.
pub struct PendingTemplate {
    path: PathBuf,
    identity: mistkit::filesystem::Identity,
    committed: bool,
}
impl PendingTemplate {
    pub fn copy(src: &Path, dir: &Path, name: &str) -> std::io::Result<Self> {
        if Path::new(name).file_name() != Some(name.as_ref()) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        fs::create_dir_all(dir)?;
        let stage = mistkit::filesystem::Stage::new(dir)?;
        let file = stage.path().join("template");
        fs::copy(src, &file)?;
        let path = dir.join(name);
        mistkit::filesystem::publish(&file, &path)?;
        Ok(Self {
            identity: mistkit::filesystem::Identity::read(&path)?,
            path,
            committed: false,
        })
    }
    pub fn commit(mut self) {
        self.committed = true
    }
}
impl Drop for PendingTemplate {
    fn drop(&mut self) {
        if !self.committed && self.identity.matches(&self.path) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Publish only a complete file, without replacing an existing entry.
pub fn create_file_in_dir_with_lang(
    dir: &Path,
    entry: &FileTypeEntry,
    naming_style: NamingStyle,
    lang: Lang,
    custom_templates_dir: &Path,
) -> Result<PathBuf, String> {
    if !dir.is_dir() {
        return Err(format!("目标目录不存在: {}", dir.display()));
    }
    let stem = base_stem_for_lang(entry, naming_style, lang);

    let stage = mistkit::filesystem::Stage::new(dir).map_err(|e| e.to_string())?;
    let staged = stage.path().join("new");
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staged)
        .map_err(|e| e.to_string())?;
    write_template(&mut file, entry, custom_templates_dir)?;
    file.sync_data().map_err(|e| e.to_string())?;
    drop(file);
    for attempt in 0..10_000u32 {
        let filename = candidate_filename(&stem, &entry.extension, naming_style, attempt);
        let target = dir.join(filename);
        match mistkit::filesystem::publish(&staged, &target) {
            Ok(()) => return Ok(target),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("创建文件失败: {e}")),
        }
    }

    Err("无法生成不重名的文件名（重名次数过多）".to_string())
}

// ---------------------------------------------------------------------------
// Minimal Text / XML / RTF Templates
// ---------------------------------------------------------------------------

const MINIMAL_RTF: &str = "{\\rtf1\\ansi\\ansicpg936\\cocoartf2761\n\
{\\fonttbl\\f0\\fnil\\fcharset134 PingFangSC-Regular;}\n\
{\\colortbl;\\red255\\green255\\blue255;}\n\
\\vieww12000\\viewh15840\\viewkind0\n\
\\pard\\pardirnatural\\partightenfactor0\n\
\\f0\\fs24 \\cf0 }\n";

const MINIMAL_HTML: &str = "<!DOCTYPE html>\n\
<html lang=\"zh-CN\">\n\
<head>\n\
  <meta charset=\"UTF-8\">\n\
  <meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">\n\
  <title>Document</title>\n\
</head>\n\
<body>\n\
  \n\
</body>\n\
</html>\n";

const MINIMAL_SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"256\" height=\"256\" viewBox=\"0 0 256 256\">\n\
</svg>\n";

const MINIMAL_DRAWIO: &str = "<mxfile host=\"app.diagrams.net\">\n\
  <diagram id=\"page-1\" name=\"Page-1\">\n\
    <mxGraphModel dx=\"1000\" dy=\"600\" grid=\"1\" gridSize=\"10\" guides=\"1\" tooltips=\"1\" connect=\"1\" arrows=\"1\" fold=\"1\" page=\"1\" pageScale=\"1\" pageWidth=\"827\" pageHeight=\"1169\">\n\
      <root>\n\
        <mxCell id=\"0\"/>\n\
        <mxCell id=\"1\" parent=\"0\"/>\n\
      </root>\n\
    </mxGraphModel>\n\
  </diagram>\n\
</mxfile>\n";

// ---------------------------------------------------------------------------
// Minimal Spec-Compliant OOXML Templates (.docx / .xlsx / .pptx)
// ---------------------------------------------------------------------------

pub fn build_minimal_docx() -> Vec<u8> {
    let entries: &[(&str, &[u8])] = &[
        (
            "[Content_Types].xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#,
        ),
        (
            "_rels/.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#,
        ),
        (
            "word/_rels/document.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#,
        ),
        (
            "word/styles.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal">
    <w:name w:val="Normal"/>
    <w:qFormat/>
  </w:style>
</w:styles>"#,
        ),
        (
            "word/document.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p/>
    <w:sectPr>
      <w:pgSz w:w="11906" w:h="16838"/>
      <w:pgMar w:top="1440" w:right="1800" w:bottom="1440" w:left="1800" w:header="851" w:footer="992" w:gutter="0"/>
    </w:sectPr>
  </w:body>
</w:document>"#,
        ),
    ];
    build_stored_zip(entries)
}

pub fn build_minimal_xlsx() -> Vec<u8> {
    let entries: &[(&str, &[u8])] = &[
        (
            "[Content_Types].xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
</Types>"#,
        ),
        (
            "_rels/.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#,
        ),
        (
            "xl/workbook.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Sheet1" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>"#,
        ),
        (
            "xl/styles.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts>
  <fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>
  <borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>
  <cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>
  <cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs>
</styleSheet>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData/>
</worksheet>"#,
        ),
    ];
    build_stored_zip(entries)
}

pub fn build_minimal_pptx() -> Vec<u8> {
    let entries: &[(&str, &[u8])] = &[
        (
            "[Content_Types].xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/>
  <Override PartName="/ppt/slides/slide1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>
  <Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/>
  <Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/>
  <Override PartName="/ppt/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/>
</Types>"#,
        ),
        (
            "_rels/.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/>
</Relationships>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="slideMasters/slideMaster1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="theme/theme1.xml"/>
</Relationships>"#,
        ),
        (
            "ppt/presentation.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentation xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:sldMasterIdLst>
    <p:sldMasterId id="2147483648" r:id="rId1"/>
  </p:sldMasterIdLst>
  <p:sldIdLst>
    <p:sldId id="256" r:id="rId2"/>
  </p:sldIdLst>
  <p:sldSz cx="12192000" cy="6858000"/>
  <p:notesSz cx="6858000" cy="9144000"/>
</p:presentation>"#,
        ),
        (
            "ppt/slides/_rels/slide1.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>
</Relationships>"#,
        ),
        (
            "ppt/slides/slide1.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld>
    <p:spTree>
      <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
      <p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>
    </p:spTree>
  </p:cSld>
  <p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr>
</p:sld>"#,
        ),
        (
            "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="../slideMasters/slideMaster1.xml"/>
</Relationships>"#,
        ),
        (
            "ppt/slideLayouts/slideLayout1.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldLayout xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" type="blank" preserve="1">
  <p:cSld name="Blank">
    <p:spTree>
      <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
      <p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>
    </p:spTree>
  </p:cSld>
  <p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr>
</p:sldLayout>"#,
        ),
        (
            "ppt/slideMasters/_rels/slideMaster1.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="../theme/theme1.xml"/>
</Relationships>"#,
        ),
        (
            "ppt/slideMasters/slideMaster1.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldMaster xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld>
    <p:bg><p:bgRef idx="1001"><a:schemeClr val="bg1"/></p:bgRef></p:bg>
    <p:spTree>
      <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
      <p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>
    </p:spTree>
  </p:cSld>
  <p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/>
  <p:sldLayoutIdLst>
    <p:sldLayoutId id="2147483649" r:id="rId1"/>
  </p:sldLayoutIdLst>
</p:sldMaster>"#,
        ),
        (
            "ppt/theme/theme1.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="Office Theme">
  <a:themeElements>
    <a:clrScheme name="Office">
      <a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1>
      <a:lt1><a:sysClr val="window" lastClr="FFFFFF"/></a:lt1>
      <a:dk2><a:srgbClr val="44546A"/></a:dk2>
      <a:lt2><a:srgbClr val="E7E6E6"/></a:lt2>
      <a:accent1><a:srgbClr val="4472C4"/></a:accent1>
      <a:accent2><a:srgbClr val="ED7D31"/></a:accent2>
      <a:accent3><a:srgbClr val="A5A5A5"/></a:accent3>
      <a:accent4><a:srgbClr val="FFC000"/></a:accent4>
      <a:accent5><a:srgbClr val="5B9BD5"/></a:accent5>
      <a:accent6><a:srgbClr val="70AD47"/></a:accent6>
      <a:hlink><a:srgbClr val="0563C1"/></a:hlink>
      <a:folHlink><a:srgbClr val="954F72"/></a:folHlink>
    </a:clrScheme>
    <a:fontScheme name="Office">
      <a:majorFont><a:latin typeface="Calibri Light"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont>
      <a:minorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont>
    </a:fontScheme>
    <a:fmtScheme name="Office">
      <a:fillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:fillStyleLst>
      <a:lnStyleLst><a:ln w="6350"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="12700"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="19050"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln></a:lnStyleLst>
      <a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst>
      <a:bgFillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:bgFillStyleLst>
    </a:fmtScheme>
  </a:themeElements>
</a:theme>"#,
        ),
    ];
    build_stored_zip(entries)
}

// ---------------------------------------------------------------------------
// Zero-dependency Store-mode ZIP builder (CRC-32 IEEE 802.3)
// ---------------------------------------------------------------------------

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central_dir = Vec::new();

    for &(name, data) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32(data);
        let size = data.len() as u32;
        let local_offset = out.len() as u32;

        // Local file header (30 bytes + filename)
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes()); // signature
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed (2.0)
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        out.extend_from_slice(&0u16.to_le_bytes()); // compression method: store
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date (2022-01-01)
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory file header (46 bytes + filename)
        central_dir.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central_dir.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central_dir.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central_dir.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // compression: store
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central_dir.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date
        central_dir.extend_from_slice(&crc.to_le_bytes());
        central_dir.extend_from_slice(&size.to_le_bytes());
        central_dir.extend_from_slice(&size.to_le_bytes());
        central_dir.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // disk number
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central_dir.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central_dir.extend_from_slice(&local_offset.to_le_bytes());
        central_dir.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central_dir.len() as u32;
    out.extend_from_slice(&central_dir);

    // End of central directory record (22 bytes)
    let count = entries.len() as u16;
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk number
    out.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::EntrySource;

    #[test]
    fn builds_valid_ooxml_zip_archives() {
        for (name, bytes) in [
            ("test.docx", build_minimal_docx()),
            ("test.xlsx", build_minimal_xlsx()),
            ("test.pptx", build_minimal_pptx()),
        ] {
            assert!(bytes.starts_with(b"PK\x03\x04"), "{name} missing ZIP magic");
            let tmp = std::env::temp_dir().join(format!("meno-{}-{name}", std::process::id()));
            fs::write(&tmp, &bytes).unwrap();
            let status = std::process::Command::new("/usr/bin/unzip")
                .args(["-t", "-q"])
                .arg(&tmp)
                .status()
                .expect("run unzip -t");
            let _ = fs::remove_file(&tmp);
            assert!(status.success(), "{name} failed unzip -t integrity test");
        }
    }

    #[test]
    fn creates_unique_files_without_overwriting() {
        let dir = std::env::temp_dir().join(format!("meno-tpl-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let entry = FileTypeEntry {
            id: "docx".to_string(),
            extension: "docx".to_string(),
            display_name: "Word 文档".to_string(),
            windows_stem: "新建 Word 文档".to_string(),
            enabled: true,
            app_name: Some("WPS Office".to_string()),
            app_bundle_id: None,
            source: EntrySource::Builtin,
            template_kind: TemplateKind::Docx,
            custom_template_filename: None,
        };

        let p1 =
            create_file_in_dir_with_lang(&dir, &entry, NamingStyle::MacOS, Lang::Zh, &dir).unwrap();
        let p2 =
            create_file_in_dir_with_lang(&dir, &entry, NamingStyle::MacOS, Lang::Zh, &dir).unwrap();
        assert_eq!(p1.file_name().unwrap(), "未命名.docx");
        assert_eq!(p2.file_name().unwrap(), "未命名 2.docx");
        assert!(fs::read(&p1).unwrap().starts_with(b"PK\x03\x04"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_files_copy_exactly_and_reject_symlinks() {
        let dir = std::env::temp_dir().join(format!("meno-stream-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let payload = (0..=255u8).cycle().take(1_048_583).collect::<Vec<_>>();
        fs::write(dir.join("input"), &payload).unwrap();
        let entry = FileTypeEntry {
            id: "demo".into(),
            extension: "bin".into(),
            display_name: "Demo".into(),
            windows_stem: "Test".into(),
            enabled: true,
            app_name: None,
            app_bundle_id: None,
            source: EntrySource::Custom,
            template_kind: TemplateKind::CustomFile,
            custom_template_filename: Some("input".into()),
        };
        let create =
            || create_file_in_dir_with_lang(&dir, &entry, NamingStyle::MacOS, Lang::En, &dir);
        let output = create().unwrap();
        assert_eq!(fs::read(&output).unwrap(), payload);
        fs::remove_file(dir.join("input")).unwrap();
        std::os::unix::fs::symlink(&output, dir.join("input")).unwrap();
        assert!(create().is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pending_copy_belongs_only_to_this_save() {
        let tmp = mistkit::filesystem::Stage::new(&std::env::temp_dir()).unwrap();
        let d = tmp.path();
        let src = d.join("source");
        let dst = d.join("copy");
        fs::write(&src, "ok").unwrap();
        let pending = PendingTemplate::copy(&src, d, "copy").unwrap();
        assert!(PendingTemplate::copy(&src, d, "copy").is_err());
        drop(pending);
        assert!(!dst.exists());
        PendingTemplate::copy(&src, d, "copy").unwrap().commit();
        assert_eq!(fs::read(dst).unwrap(), b"ok");
    }
}
