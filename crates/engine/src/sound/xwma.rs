//! Music files as the game ships them: Windows Media Audio in a RIFF file. Windows decodes them.

use color_eyre::eyre::{Result, ensure, eyre};

/// The body of a chunk of a RIFF file.
fn chunk<'a>(file: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    let mut rest = file.get(12..)?;
    loop {
        let (head, body) = rest.split_first_chunk::<8>()?;
        let length = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
        let length = length as usize;
        if head[..4] == *name {
            return body.get(..length);
        }
        rest = body.get(length + (length & 1)..)?;
    }
}

/// How the sound in a file is stored.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Format {
    channels: u16,
    rate: u32,
    bytes_per_second: u32,
    block: u16,
}

impl Format {
    fn read(file: &[u8]) -> Option<Self> {
        let format = chunk(file, b"fmt ")?;
        let short = |at: usize| Some(u16::from_le_bytes(*format.get(at..)?.first_chunk()?));
        let long = |at: usize| Some(u32::from_le_bytes(*format.get(at..)?.first_chunk()?));
        let found = Self {
            channels: short(2)?,
            rate: long(4)?,
            bytes_per_second: long(8)?,
            block: short(12)?,
        };
        // 0x161 is the second version of Windows Media Audio.
        let known = short(0)? == 0x161
            && (1..=2).contains(&found.channels)
            && (1..=192_000).contains(&found.rate)
            && found.block > 0;
        known.then_some(found)
    }
}

/// A file that every player understands. One that is such a file already stays as it is.
pub(super) fn to_wave(file: Vec<u8>) -> Result<Vec<u8>> {
    if file.get(8..12) == Some(b"WAVE") {
        return Ok(file);
    }
    ensure!(file.get(8..12) == Some(b"XWMA"), "it is no music file");
    let format = Format::read(&file).ok_or_else(|| eyre!("its format is not known"))?;
    let data = chunk(&file, b"data").ok_or_else(|| eyre!("it holds no music"))?;
    wave(format, &decode(format, data)?)
}

/// Samples of 16 bits as a file.
fn wave(format: Format, samples: &[u8]) -> Result<Vec<u8>> {
    let length = u32::try_from(samples.len())?;
    let all = length
        .checked_add(36)
        .ok_or_else(|| eyre!("it is too long"))?;
    let frame = format.channels * 2;
    let mut file = Vec::with_capacity(samples.len() + 44);
    file.extend(b"RIFF");
    file.extend(all.to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16_u32.to_le_bytes());
    file.extend(1_u16.to_le_bytes());
    file.extend(format.channels.to_le_bytes());
    file.extend(format.rate.to_le_bytes());
    file.extend((format.rate * u32::from(frame)).to_le_bytes());
    file.extend(frame.to_le_bytes());
    file.extend(16_u16.to_le_bytes());
    file.extend(b"data");
    file.extend(length.to_le_bytes());
    file.extend(samples);
    Ok(file)
}

#[cfg(not(windows))]
fn decode(_: Format, _: &[u8]) -> Result<Vec<u8>> {
    Err(eyre!("only Windows decodes the game's music so far"))
}

#[cfg(windows)]
fn decode(format: Format, data: &[u8]) -> Result<Vec<u8>> {
    use std::mem::ManuallyDrop;
    use windows::{
        Win32::{
            Media::MediaFoundation::{
                IMFMediaType, IMFTransform, MF_E_TRANSFORM_NEED_MORE_INPUT,
                MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
                MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS,
                MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_MT_USER_DATA,
                MF_VERSION, MFAudioFormat_PCM, MFAudioFormat_WMAudioV8, MFCreateMediaType,
                MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Audio, MFSTARTUP_LITE,
                MFShutdown, MFStartup, MFT_MESSAGE_COMMAND_DRAIN, MFT_OUTPUT_DATA_BUFFER,
            },
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
        },
        core::{GUID, Result as WindowsResult},
    };

    /// The decoder for Windows Media Audio that comes with Windows.
    const DECODER: GUID = GUID::from_u128(0x2eeb_4adf_4578_4d10_bca7_bb95_5f56_320a);
    /// The files leave out how their blocks are packed. All of the game's are packed the same way.
    const PACKING: [u8; 10] = [0, 0x88, 0, 0, 0x1F, 0, 0, 0, 0, 0];

    /// Closes what `open` opened, in the order that Windows asks for.
    struct Session;
    impl Session {
        fn open() -> WindowsResult<Self> {
            // SAFETY: both calls only count users on this thread and process. `Drop` undoes them.
            unsafe {
                // silent-ok: this `ok` of Windows gives its error on.
                CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
                if let Err(error) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
                    CoUninitialize();
                    return Err(error);
                }
            }
            Ok(Self)
        }
    }
    impl Drop for Session {
        fn drop(&mut self) {
            // SAFETY: a `Session` exists only after both were started, and everything made in it
            // is dropped before it.
            unsafe {
                if let Err(error) = MFShutdown() {
                    bevy::log::debug!("the music decoder did not close: {error}");
                }
                CoUninitialize();
            }
        }
    }

    let kind = |subtype: &GUID, bytes: u32, block: u32| -> WindowsResult<IMFMediaType> {
        // SAFETY: the type is new and only this thread has it.
        unsafe {
            let kind = MFCreateMediaType()?;
            kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            kind.SetGUID(&MF_MT_SUBTYPE, subtype)?;
            kind.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(format.channels))?;
            kind.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, format.rate)?;
            kind.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes)?;
            kind.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block)?;
            kind.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            Ok(kind)
        }
    };

    let _session = Session::open()?;
    let frame = u32::from(format.channels) * 2;
    let packed = kind(
        &MFAudioFormat_WMAudioV8,
        format.bytes_per_second,
        u32::from(format.block),
    )?;
    let plain = kind(&MFAudioFormat_PCM, format.rate * frame, frame)?;
    // SAFETY: the decoder stays on this thread, and both types live until it has copied them.
    let (decoder, room) = unsafe {
        packed.SetBlob(&MF_MT_USER_DATA, &PACKING)?;
        let decoder: IMFTransform = CoCreateInstance(&DECODER, None, CLSCTX_INPROC_SERVER)?;
        decoder.SetInputType(0, &packed, 0)?;
        decoder.SetOutputType(0, &plain, 0)?;
        let room = decoder.GetOutputStreamInfo(0)?.cbSize.max(1 << 16);
        (decoder, room)
    };

    let mut samples = Vec::new();
    let mut take = || -> WindowsResult<()> {
        loop {
            // SAFETY: the decoder gets a new sample with a buffer of the size it asks for. The
            // sample is dropped once, right after the call. What is read lies inside the locked
            // buffer, by the length that Windows gives with it.
            unsafe {
                let buffer = MFCreateMemoryBuffer(room)?;
                let sample = MFCreateSample()?;
                sample.AddBuffer(&buffer)?;
                let mut out = [MFT_OUTPUT_DATA_BUFFER {
                    pSample: ManuallyDrop::new(Some(sample)),
                    ..Default::default()
                }];
                let done = decoder.ProcessOutput(0, &mut out, &mut 0);
                let [out] = out;
                drop(ManuallyDrop::into_inner(out.pSample));
                drop(ManuallyDrop::into_inner(out.pEvents));
                match done {
                    Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    done => done?,
                }
                let (mut start, mut length) = (std::ptr::null_mut(), 0);
                buffer.Lock(&mut start, None, Some(&mut length))?;
                if !start.is_null() {
                    samples.extend_from_slice(std::slice::from_raw_parts(start, length as usize));
                }
                buffer.Unlock()?;
            }
        }
    };
    for block in data.chunks(usize::from(format.block)) {
        let length = u32::try_from(block.len())?;
        // SAFETY: the new buffer holds `length` bytes, and as many are copied into it while it is
        // locked.
        unsafe {
            let buffer = MFCreateMemoryBuffer(length)?;
            let mut start = std::ptr::null_mut();
            buffer.Lock(&mut start, None, None)?;
            std::ptr::copy_nonoverlapping(block.as_ptr(), start, block.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(length)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            decoder.ProcessInput(0, &sample, 0)?;
        }
        take()?;
    }
    // SAFETY: the message has no data of its own.
    unsafe { decoder.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)? };
    take()?;
    ensure!(!samples.is_empty(), "it holds no sound");
    Ok(samples)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packed(kind: u16) -> Vec<u8> {
        let mut file = b"RIFF\0\0\0\0XWMAfmt ".to_vec();
        file.extend(18_u32.to_le_bytes());
        file.extend(kind.to_le_bytes());
        file.extend(2_u16.to_le_bytes());
        file.extend(44_100_u32.to_le_bytes());
        file.extend(6_000_u32.to_le_bytes());
        file.extend(2_230_u16.to_le_bytes());
        file.extend([16, 0, 0, 0]);
        file.extend(b"odd \x01\0\0\0\x07\0data\x02\0\0\0ab");
        file
    }

    #[test]
    fn a_file_tells_its_format_and_data() {
        let file = packed(0x161);
        let format = Format {
            channels: 2,
            rate: 44_100,
            bytes_per_second: 6_000,
            block: 2_230,
        };
        assert_eq!(Format::read(&file), Some(format));
        assert_eq!(chunk(&file, b"data"), Some(&b"ab"[..]));
        assert_eq!(chunk(&file, b"none"), None);
        assert_eq!(chunk(&file[..file.len() - 1], b"data"), None);
        assert!(to_wave(packed(0x162)).is_err());
        assert!(to_wave(b"RIFF".to_vec()).is_err());

        let wave = wave(format, &[1, 2, 3, 4]).unwrap();
        assert_eq!(wave.len(), 48);
        assert_eq!(chunk(&wave, b"data"), Some(&[1, 2, 3, 4][..]));
        assert_eq!(to_wave(wave.clone()).unwrap(), wave);
    }

    #[test]
    #[cfg(windows)]
    #[ignore = "needs an installed Skyrim"]
    fn the_main_theme_is_as_long_as_its_file_says() {
        let data = game_files::detection::find_skyrim_data_dir().unwrap();
        let sources = game_files::textures::TextureSources {
            archives: vec![data.join("Skyrim - Sounds.bsa")],
            data: Some(data),
            ..Default::default()
        };
        let files = game_files::files::GameFiles::open(
            &sources,
            &["sound", "music"],
            game_files::sounds::sound_key,
        )
        .unwrap();
        let file = files.read("music/special/mus_maintheme.xwm");
        let file = file.unwrap().unwrap();
        // The table of what is decoded after each block ends with the whole length.
        let table = chunk(&file, b"dpds").unwrap();
        let whole = u32::from_le_bytes(*table.last_chunk().unwrap());
        let wave = to_wave(file).unwrap();
        assert_eq!(chunk(&wave, b"data").unwrap().len(), whole as usize);
    }
}
