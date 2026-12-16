//! Local Windows OCR. A single engine processes pages sequentially on the import thread.
use crate::{ImportControl, ParsedBook, split_txt};
use anyhow::{Context, Result, ensure};
use std::{fs::File, io::Read, path::Path};
use windows::{
    Data::Pdf::{PdfDocument, PdfPageRenderOptions},
    Graphics::Imaging::{BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat},
    Media::Ocr::OcrEngine,
    Storage::Streams::{DataWriter, InMemoryRandomAccessStream},
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
};

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: created only after successful RoInitialize on this same thread.
        unsafe { RoUninitialize() }
    }
}

// Keep the apartment alive until all WinRT objects have been released.
pub(super) struct Reader {
    engine: OcrEngine,
    max: u32,
    _apartment: Apartment,
}
impl Reader {
    pub(super) fn new(language: &str) -> Result<Self> {
        // SAFETY: balanced by Apartment, including on every early return. Studio
        // calls this on a background thread with no Slint apartment or event loop.
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED)?;
        }
        let _apartment = Apartment;
        let languages = OcrEngine::AvailableRecognizerLanguages()?;
        let mut installed = Vec::new();
        let mut selected = None;
        for candidate in languages {
            let tag = candidate.LanguageTag()?.to_string();
            if tag.eq_ignore_ascii_case(language)
                || (selected.is_none() && tag.split('-').next() == language.split('-').next())
            {
                selected = Some(candidate);
            }
            installed.push(tag);
        }
        let lang = selected.with_context(|| {
            format!(
                "Windows OCR · {language} unavailable / chưa cài. Installed / đã cài: {}",
                installed.join(", ")
            )
        })?;
        let engine = OcrEngine::TryCreateFromLanguage(&lang)?;
        Ok(Self {
            engine,
            max: OcrEngine::MaxImageDimension()?,
            _apartment,
        })
    }
    pub(super) fn image(&self, bytes: Vec<u8>, control: &ImportControl<'_>) -> Result<String> {
        ensure!(
            [
                b"\x89PNG\r\n\x1a\n".as_slice(),
                b"\xff\xd8\xff",
                b"BM",
                b"II*\0",
                b"MM\0*"
            ]
            .iter()
            .any(|sig| bytes.starts_with(sig)),
            "Expected PNG, JPEG, BMP or TIFF"
        );
        let stream = memory_stream(bytes)?;
        self.recognize(&stream, Some(control))
    }
    fn recognize(
        &self,
        stream: &InMemoryRandomAccessStream,
        control: Option<&ImportControl<'_>>,
    ) -> Result<String> {
        let decoder = BitmapDecoder::CreateAsync(stream)?.join()?;
        let count = decoder.FrameCount()?;
        ensure!(
            (1..=128).contains(&count),
            "Invalid OCR page count (max 128)"
        );
        let max = self.max;
        let mut pixels = 0u64;
        let mut text = String::new();
        for i in 0..count {
            if let Some(c) = control {
                (c.checkpoint)(i as usize + 1, count as usize)?;
            }
            let frame = decoder.GetFrameAsync(i)?.join()?;
            let (width, height) = (frame.PixelWidth()?, frame.PixelHeight()?);
            ensure!(
                (1..=max).contains(&width) && (1..=max).contains(&height),
                "Windows OCR image dimension limit: {max} px"
            );
            let area = u64::from(width) * u64::from(height);
            pixels += area;
            ensure!(
                area <= 24_000_000 && pixels <= 128_000_000,
                "Image pixel budget exceeded"
            );
            let bitmap = frame
                .GetSoftwareBitmapConvertedAsync(BitmapPixelFormat::Bgra8, BitmapAlphaMode::Ignore)?
                .join()?;
            let result = self.engine.RecognizeAsync(&bitmap)?.join()?;
            for line in result.Lines()? {
                text.push_str(&line.Text()?.to_string());
                text.push('\n');
            }
            text.push('\n');
            ensure!(text.len() <= 4 * 1024 * 1024, "Too much OCR text");
        }
        Ok(text)
    }
}

fn memory_stream(bytes: Vec<u8>) -> Result<InMemoryRandomAccessStream> {
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::new()?;
    writer.WriteBytes(&bytes)?;
    ensure!(
        stream.WriteAsync(&writer.DetachBuffer()?)?.join()? as usize == bytes.len(),
        "Incomplete stream"
    );
    drop(bytes);
    stream.Seek(0)?;
    Ok(stream)
}

pub(super) fn read(path: &Path, language: &str, control: &ImportControl<'_>) -> Result<ParsedBook> {
    const LIMIT: usize = 32 * 1024 * 1024;
    let mut bytes = Vec::new();
    File::open(path)?
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(
        (1..=LIMIT).contains(&bytes.len()),
        "Invalid OCR image size (max 32 MiB)"
    );
    let reader = Reader::new(language)?;
    book(&reader.image(bytes, control)?, language)
}
fn book(text: &str, language: &str) -> Result<ParsedBook> {
    ensure!(
        !text.trim().is_empty(),
        "Windows OCR found no text / Không tìm thấy chữ trong ảnh"
    );
    Ok(ParsedBook {
        author: None,
        chapters: split_txt(text)?,
        title: None,
        cover: None,
        source_language: Some(language.into()),
    })
}

pub(super) fn pdf(path: &Path, language: &str, control: &ImportControl<'_>) -> Result<ParsedBook> {
    let bytes = crate::pdf::read_pdf(path)?;
    let count = crate::pdf::validated_page_count(&bytes)?;
    ensure!((1..=1000).contains(&count), "PDF OCR requires 1–1000 pages");
    let reader = Reader::new(language)?;
    let stream = memory_stream(bytes)?;
    let doc = PdfDocument::LoadFromStreamAsync(&stream)?.join()?;
    ensure!(
        !doc.IsPasswordProtected()? && doc.PageCount()? as usize == count,
        "Protected PDF or inconsistent page count"
    );
    let mut text = String::new();
    for i in 0..count {
        (control.checkpoint)(i + 1, count)?;
        let page = doc.GetPage(i as u32)?;
        let size = page.Size()?;
        let (w, h) = (size.Width, size.Height);
        ensure!(
            w.is_finite() && h.is_finite() && w > 0. && h > 0.,
            "Invalid PDF page dimensions"
        );
        // WinRT measures at 96 DPI. Render at 192 DPI or less, bounding each bitmap.
        let scale = (reader.max.min(2800) as f32 / w.max(h)).min(2.);
        let options = PdfPageRenderOptions::new()?;
        options.SetDestinationWidth((w * scale).round().max(1.) as u32)?;
        options.SetDestinationHeight((h * scale).round().max(1.) as u32)?;
        options.SetIsIgnoringHighContrast(true)?;
        let rendered = InMemoryRandomAccessStream::new()?;
        page.RenderWithOptionsToStreamAsync(&rendered, &options)?
            .join()
            .with_context(|| format!("Render PDF page {}", i + 1))?;
        page.Close()?;
        rendered.Seek(0)?;
        let value = reader
            .recognize(&rendered, None)
            .with_context(|| format!("OCR page {}", i + 1))?;
        if !value.trim().is_empty() {
            text.push_str(value.trim());
            text.push_str("\n\n");
        }
        ensure!(
            text.len() <= 32 * 1024 * 1024,
            "PDF OCR text exceeds 32 MiB"
        );
    }
    book(&text, language)
}

#[cfg(test)]
fn scan_fixture(jpeg: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![];
    let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 675 120] /Resources << /XObject << /Im 5 0 R >> >> /Contents 6 0 R >>";
    let paint = "q 675 0 0 120 0 0 cm /Im Do Q";
    for (idx,body) in ["<< /Type /Catalog /Pages 2 0 R >>","<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",page,page,&format!("<< /Type /XObject /Subtype /Image /Width 900 /Height 160 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream",jpeg.len()),&format!("<< /Length {} >>\nstream\n{paint}\nendstream",paint.len())].iter().enumerate(){
        offsets.push(bytes.len());
        writeln!(&mut bytes,"{} 0 obj\n{body}",idx+1).unwrap();
        if idx==4{bytes.extend(jpeg);bytes.extend(b"\nendstream\n");}
        bytes.extend(b"endobj\n");
    }
    let start = bytes.len();
    bytes.extend(b"xref\n0 7\n0000000000 65535 f \n");
    for off in offsets {
        writeln!(&mut bytes, "{off:010} 00000 n ").unwrap();
    }
    writeln!(
        &mut bytes,
        "trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF"
    )
    .unwrap();
    bytes
}
#[test]
#[ignore = "Requires Windows English OCR and Windows PowerShell"]
fn offline_image_ocr() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let status=std::process::Command::new("powershell.exe").current_dir(tmp.path()).args(["-NoProfile","-NonInteractive","-Command",r#"
    $ErrorActionPreference='Stop'
    Add-Type -AssemblyName System.Drawing
    $img=[Drawing.Bitmap]::new(900,160)
    $g=[Drawing.Graphics]::FromImage($img)
    $g.Clear([Drawing.Color]::White)
    $g.DrawString('The lighthouse at sea',[Drawing.Font]::new('Arial',40),[Drawing.Brushes]::Black,25,20)
    $g.Dispose()
    foreach ($format in 'Png','Jpeg','Bmp','Tiff') {
        $img.Save([IO.Path]::Combine($PWD.Path, "Page.$format"),[Drawing.Imaging.ImageFormat]::$format)
    }
    $img.Dispose()
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $pages=New-Item -ItemType Directory -Path 'Pages'
    Copy-Item Page.Png Pages/1.png
    Copy-Item Page.Jpeg Pages/2.jpg
    [IO.Compression.ZipFile]::CreateFromDirectory($pages.FullName,[IO.Path]::Combine($PWD.Path,'Pages.cbz'))
    "#]).status()?;
    ensure!(status.success(), "Image generation failed");
    for ext in ["Png", "Jpeg", "Bmp", "Tiff"] {
        let source = tmp.path().join(format!("Page.{ext}"));
        let folder = crate::import_book(&source, &tmp.path().join("Books"), "en", "en")?;
        let db = rusqlite::Connection::open(folder.join("project.db"))?;
        let text: String = db.query_row("SELECT text FROM chapters", [], |r| r.get(0))?;
        assert!(text.to_lowercase().contains("lighthouse"), "{ext}: {text}");
        assert_eq!(
            std::fs::read(source)?,
            std::fs::read(folder.join(format!("source/original.{}", ext.to_lowercase())))?
        );
    }
    assert!(
        read(
            &tmp.path().join("Page.Png"),
            "zz",
            &ImportControl::default()
        )
        .is_err()
    );
    let archive = tmp.path().join("Pages.cbz");
    let comic = crate::import_book(&archive, &tmp.path().join("Books"), "en", "en")?;
    let db = rusqlite::Connection::open(comic.join("project.db"))?;
    let text: String = db.query_row("SELECT text FROM chapters", [], |r| r.get(0))?;
    assert_eq!(text.to_lowercase().matches("lighthouse").count(), 2);
    let file = tmp.path().join("Bản quét.pdf");
    let jpeg = std::fs::read(tmp.path().join("Page.Jpeg"))?;
    let data = scan_fixture(&jpeg);
    std::fs::write(&file, &data)?;
    assert!(crate::parse_pdf(&file).is_err());
    let destination = tmp.path().join("OCR");
    let import = |checkpoint: &dyn Fn(usize, usize) -> Result<()>| {
        crate::import_book_controlled(
            &file,
            &destination,
            crate::ImportOptions {
                title: None,
                source_language: Some("en"),
                target_language: "vi",
                project_dir_name: Some("scan"),
            },
            &ImportControl {
                ocr_pdf: true,
                checkpoint,
            },
        )
    };
    let failed = import(&|i, _| {
        ensure!(i != 2, "Cancelled");
        Ok(())
    })
    .unwrap_err();
    assert!(failed.to_string().contains("Cancelled"), "{failed:#}");
    assert_eq!(std::fs::read_dir(&destination)?.count(), 0);
    let project = import(&|_, _| Ok(()))?;
    let db = rusqlite::Connection::open(project.join("project.db"))?;
    let text: String = db.query_row("SELECT text FROM chapters", [], |r| r.get(0))?;
    assert_eq!(
        text.to_lowercase().matches("lighthouse").count(),
        2,
        "{text}"
    );
    assert_eq!(std::fs::read(project.join("source/original.pdf"))?, data);
    Ok(())
}
