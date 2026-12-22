//! Text in pictures, read by the engine that comes with Windows.
//!
//! The engine runs in a process of its own that lasts as long as there are pictures to read, so
//! the launcher never carries it. Both sides talk through the standard input and output of that
//! process. A picture goes as its length and its PNG file. The answer is one byte that says what
//! it is, a length and a text.

use std::{
    io::{self, Read, Write},
    os::windows::process::CommandExt,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

use windows::{
    Graphics::Imaging::{
        BitmapAlphaMode, BitmapDecoder, BitmapInterpolationMode, BitmapPixelFormat,
        BitmapTransform, ColorManagementMode, ExifOrientationMode, SoftwareBitmap,
    },
    Media::Ocr::OcrEngine,
    Storage::Streams::{DataWriter, InMemoryRandomAccessStream},
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

/// Starts this program as the process that reads pictures.
pub const TEXT_ARGUMENT: &str = "--read-image-text";
/// The engine misses accents in small letters, so pictures up to this size are read at twice it.
const ENLARGED_UP_TO: u32 = 4_000;

const READ: u8 = 0;
const UNREADABLE: u8 = 1;
const UNAVAILABLE: u8 = 2;

/// The process that reads pictures. It ends when this is dropped.
pub struct TextReader {
    process: Child,
    input: Option<ChildStdin>,
    output: ChildStdout,
}

impl TextReader {
    /// # Errors
    /// Returns an error when the process does not start.
    pub fn start() -> Result<Self, String> {
        let mut process = Command::new(std::env::current_exe().map_err(text)?)
            .arg(TEXT_ARGUMENT)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(text)?;
        let input = process.stdin.take();
        let output = process.stdout.take().ok_or("The text reader has no output")?;
        Ok(Self { process, input, output })
    }

    /// The text of a PNG file, empty when it has none; `None` when the picture cannot be read.
    ///
    /// # Errors
    /// Returns an error when Windows cannot read any picture.
    pub fn read(&mut self, png: &[u8]) -> Result<Option<String>, String> {
        let input = self.input.as_mut().ok_or("The text reader has no input")?;
        let sent = send(input, png);
        // A reader that gave up says why before it ends, and then sending fails.
        let (kind, answer) =
            answer(&mut self.output).map_err(|error| text(sent.err().unwrap_or(error)))?;
        match kind {
            READ => Ok(Some(answer)),
            UNREADABLE => Ok(None),
            _ => Err(answer),
        }
    }
}

impl Drop for TextReader {
    fn drop(&mut self) {
        // The process ends when there is nothing more to read.
        drop(self.input.take());
        let _ = self.process.wait();
    }
}

#[expect(clippy::needless_pass_by_value, reason = "it is given to `map_err`")]
fn text(error: io::Error) -> String {
    error.to_string()
}

fn send(output: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    let length = u32::try_from(bytes.len()).map_err(io::Error::other)?;
    output.write_all(&length.to_le_bytes())?;
    output.write_all(bytes)?;
    output.flush()
}

/// `None` at the end of the input.
fn receive(input: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut length = [0; 4];
    match input.read_exact(&mut length) {
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        read => read?,
    }
    let length = u32::from_le_bytes(length);
    let mut bytes = Vec::new();
    input.take(u64::from(length)).read_to_end(&mut bytes)?;
    if u32::try_from(bytes.len()) == Ok(length) {
        Ok(Some(bytes))
    } else {
        Err(io::ErrorKind::UnexpectedEof.into())
    }
}

fn answer(input: &mut impl Read) -> io::Result<(u8, String)> {
    let mut kind = [0];
    input.read_exact(&mut kind)?;
    let bytes = receive(input)?.ok_or(io::ErrorKind::UnexpectedEof)?;
    Ok((kind[0], String::from_utf8_lossy(&bytes).into_owned()))
}

/// The other side of [`TextReader`]: read every picture of `input` until it ends.
///
/// # Errors
/// Returns an error when Windows has no language to read, or the launcher is gone.
pub fn read_image_texts(mut input: impl Read, mut output: impl Write) -> Result<(), String> {
    let mut reply = |kind: u8, answer: &str| {
        output.write_all(&[kind])?;
        send(&mut output, answer.as_bytes())
    };
    let engine = match engine() {
        Ok(engine) => engine,
        Err(error) => {
            reply(UNAVAILABLE, &error).map_err(text)?;
            return Err(error);
        }
    };
    while let Some(png) = receive(&mut input).map_err(text)? {
        match recognize(&engine, &png) {
            Ok(found) => reply(READ, &found),
            Err(error) => reply(UNREADABLE, &error.message()),
        }
        .map_err(text)?;
    }
    Ok(())
}

/// The engine for the languages of the user, or for any language Windows can read.
fn engine() -> Result<OcrEngine, String> {
    OcrEngine::TryCreateFromUserProfileLanguages()
        .or_else(|_| {
            let language = OcrEngine::AvailableRecognizerLanguages()?.GetAt(0)?;
            OcrEngine::TryCreateFromLanguage(&language)
        })
        .map_err(|error| format!("Windows cannot read text in images: {}", error.message()))
}

fn recognize(engine: &OcrEngine, png: &[u8]) -> windows::core::Result<String> {
    let found = engine.RecognizeAsync(&bitmap(png)?)?.get()?;
    let mut lines = Vec::new();
    for line in found.Lines()? {
        lines.push(line.Text()?.to_string());
    }
    Ok(lines.join("\n"))
}

fn bitmap(png: &[u8]) -> windows::core::Result<SoftwareBitmap> {
    let file = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&file)?;
    writer.WriteBytes(png)?;
    writer.StoreAsync()?.get()?;
    writer.DetachStream()?;
    file.Seek(0)?;
    let decoder = BitmapDecoder::CreateAsync(&file)?.get()?;
    let size = (decoder.PixelWidth()?, decoder.PixelHeight()?);
    let (width, height) = reading_size(size, OcrEngine::MaxImageDimension()?);
    let transform = BitmapTransform::new()?;
    transform.SetScaledWidth(width)?;
    transform.SetScaledHeight(height)?;
    transform.SetInterpolationMode(BitmapInterpolationMode::Cubic)?;
    decoder
        .GetSoftwareBitmapTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
            &transform,
            ExifOrientationMode::IgnoreExifOrientation,
            ColorManagementMode::DoNotColorManage,
        )?
        .get()
}

/// The size a picture is read at. The engine takes no side longer than `limit`.
fn reading_size((width, height): (u32, u32), limit: u32) -> (u32, u32) {
    let longest = width.max(height).max(1);
    if longest <= ENLARGED_UP_TO.min(limit / 2) {
        return (width * 2, height * 2);
    }
    if longest <= limit {
        return (width, height);
    }
    let fit = |side: u32| {
        let side = u64::from(side) * u64::from(limit) / u64::from(longest);
        u32::try_from(side).unwrap_or(limit).max(1)
    };
    (fit(width), fit(height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_pictures_are_enlarged_and_huge_ones_fit() {
        assert_eq!(reading_size((300, 200), 10_000), (600, 400));
        assert_eq!(reading_size((4_001, 200), 10_000), (4_001, 200));
        assert_eq!(reading_size((20_000, 1), 10_000), (10_000, 1));
        assert_eq!(reading_size((3_000, 10), 5_000), (3_000, 10));
    }

    #[test]
    fn messages_survive_the_trip_and_cut_ones_fail() {
        let mut bytes = Vec::new();
        send(&mut bytes, "añadir".as_bytes()).unwrap();
        send(&mut bytes, b"").unwrap();
        let mut input = &bytes[..];
        assert_eq!(receive(&mut input).unwrap().unwrap(), "añadir".as_bytes());
        assert_eq!(receive(&mut input).unwrap().unwrap(), b"");
        assert_eq!(receive(&mut input).unwrap(), None);
        assert!(receive(&mut &bytes[..6]).is_err());
    }
}
