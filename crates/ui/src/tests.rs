use super::*;
use crate::pages::{Blend, PAGE, Work};
use bevy::{
    app::PluginsState,
    asset::RenderAssetUsages,
    render::{
        RenderPlugin,
        pipelined_rendering::PipelinedRenderingPlugin,
        render_resource::{Extent3d, TextureDimension, TextureFormat},
        settings::RenderCreation,
        view::screenshot::{Screenshot, ScreenshotCaptured},
    },
    window::ExitCondition,
    winit::WinitPlugin,
};
use game_files::{bsa, detection, source::ArchiveSource};
use std::{
    fs::File,
    sync::mpsc,
    time::{Duration, Instant},
};
use ui_movie::raster::{Canvas, Painter};

const SIZE: [u32; 2] = [1280, 720];
/// What is behind the interface.
const GREY: u8 = 70;

fn library(names: &[&str]) -> Library {
    let data = detection::find_skyrim_data_dir().expect("the game is not installed");
    let file = File::open(data.join("Skyrim - Interface.bsa")).unwrap();
    let source = ArchiveSource::from_file(file).unwrap();
    let entries = bsa::read_entries(&source).unwrap();
    let read = |wanted: &str| {
        let entry = entries.iter().find(|entry| {
            let name = entry.name.rsplit(['/', '\\']).next();
            name.is_some_and(|name| name.eq_ignore_ascii_case(wanted))
        });
        let entry = entry.ok_or_else(|| wanted.to_owned())?;
        entry.decompress(&source).map_err(|error| error.to_string())
    };
    let (library, problems) = Library::load(names, read);
    assert_eq!(problems, [""; 0]);
    library
}

/// Lays everything like the shader does.
fn lay(pages: &mut Vec<Vec<[f32; 4]>>, work: &Work) -> Canvas {
    for upload in &work.uploads {
        while pages.len() <= upload.page as usize {
            pages.push(vec![[0.0; 4]; (PAGE * PAGE) as usize]);
        }
        for (index, pixel) in upload.bytes.as_chunks::<4>().0.iter().enumerate() {
            let index = index as u32;
            let at = upload.at + UVec2::new(index % upload.size.x, index / upload.size.x);
            pages[upload.page as usize][(at.y * PAGE + at.x) as usize] =
                pixel.map(|part| f32::from(part) / 255.0);
        }
    }
    let size = work.size.to_array().map(|side| side as usize);
    let mut canvas = Canvas::new(size);
    let blends = work.runs.iter();
    let blends = blends.flat_map(|(blend, count)| (0..*count).map(move |_| *blend));
    for (quad, blend) in work.quads.iter().zip(blends) {
        let [x, y, width, height, from_x, from_y, page, _, rest @ ..] = quad;
        let (times, plus, cut) = (&rest[..4], &rest[4..8], &rest[8..]);
        let pixel =
            |page: f32, x: f32, y: f32| pages[page as usize][(y as u32 * PAGE + x as u32) as usize];
        for row in 0..*height as i32 {
            for column in 0..*width as i32 {
                let (row, column) = (row as f32, column as f32);
                let (at_x, at_y) = (x + column, y + row);
                if at_x < 0.0 || at_y < 0.0 || at_x >= size[0] as f32 || at_y >= size[1] as f32 {
                    continue;
                }
                let found = pixel(*page, from_x + column, from_y + row);
                if found[3] <= 0.0 {
                    continue;
                }
                let seen = match cut[2] >= 0.0 {
                    true => pixel(cut[2], at_x + cut[0], at_y + cut[1])[3],
                    false => 1.0,
                };
                let mut over: [f32; 4] = std::array::from_fn(|part| {
                    let plain = if part == 3 {
                        found[3]
                    } else {
                        found[part] / found[3]
                    };
                    (plain * times[part] + plus[part]).clamp(0.0, 1.0)
                });
                for part in 0..3 {
                    over[part] *= over[3];
                }
                let under = &mut canvas.pixels[at_y as usize * size[0] + at_x as usize];
                *under = std::array::from_fn(|part| {
                    let over_part = over[part] * seen;
                    let rest = under[part] * (1.0 - over[3] * seen);
                    match (blend, part) {
                        (Blend::Add, 3) => under[3],
                        (Blend::Add, _) => (under[part] + over_part).min(1.0),
                        _ => over_part + rest,
                    }
                });
            }
        }
    }
    canvas
}

fn screen(name: &str) -> Screen {
    let mut screen = Screen::default();
    screen.set_library(Arc::new(library(&[name])));
    assert!(screen.open(name, 0).is_some());
    screen
}

/// The mean and the largest difference of two pictures over grey, in steps of 255.
fn differences(one: &[[f32; 3]], other: &[[f32; 3]]) -> (f32, f32) {
    let each = one.iter().zip(other);
    let each = each.flat_map(|(a, b)| (0..3).map(|part| (a[part] - b[part]).abs() * 255.0));
    let (sum, most) = each.fold((0.0_f64, 0.0_f32), |(sum, most), step| {
        (sum + f64::from(step), most.max(step))
    });
    ((sum / (one.len() * 3) as f64) as f32, most)
}

fn over_grey(canvas: &Canvas) -> Vec<[f32; 3]> {
    let grey = f32::from(GREY) / 255.0;
    let pixels = canvas.pixels.iter();
    pixels
        .map(|[r, g, b, a]| [r, g, b].map(|part| (part + grey * (1.0 - a)).min(1.0)))
        .collect()
}

fn whole(screen: &Screen) -> Canvas {
    let layer = &screen.layers[0];
    let size = SIZE.map(|side| side as usize);
    let stage = layer.player.movie().stage;
    Painter::new(&screen.library, stage, size).paint(&layer.player.draws())
}

/// Set `MUDCRAB_INTERFACE_PICTURE` to a folder to look at the pictures.
fn save(name: &str, pixels: &[[f32; 3]]) {
    let Ok(folder) = std::env::var("MUDCRAB_INTERFACE_PICTURE") else {
        return;
    };
    let bytes = pixels
        .iter()
        .flatten()
        .map(|part| (part * 255.0).round() as u8);
    let picture = image::RgbImage::from_raw(SIZE[0], SIZE[1], bytes.collect()).unwrap();
    picture.save(format!("{folder}/{name}.png")).unwrap();
}

const MOVIES: [&str; 4] = [
    "hudmenu.swf",
    "messagebox.swf",
    "dialoguemenu.swf",
    "map.swf",
];

#[test]
#[ignore = "needs the game"]
fn small_pictures_look_like_the_whole() {
    let mut worst = 0.0_f32;
    for name in MOVIES {
        let mut screen = screen(name);
        let mut pages = Pages::default();
        let mut card = Vec::new();
        for frame in 0..3 {
            let begin = Instant::now();
            add_all(&screen, &mut pages, UVec2::from_array(SIZE));
            pages.end();
            let took = begin.elapsed();
            assert!(!pages.is_full(), "{name}");
            let work = pages.take().unwrap();
            let sent: usize = work.uploads.iter().map(|upload| upload.bytes.len()).sum();
            let laid = lay(&mut card, &work);
            let whole = over_grey(&whole(&screen));
            let laid = over_grey(&laid);
            let (mean, most) = differences(&laid, &whole);
            save(&format!("split-{name}-{frame}"), &laid);
            save(&format!("whole-{name}-{frame}"), &whole);
            println!(
                "{name} {frame}: {took:?}, {} quads, {} KB new, differs {mean} {most}",
                work.quads.len(),
                sent / 1024
            );
            worst = worst.max(mean);
            for _ in 0..5 {
                screen.layers[0].change().advance();
            }
        }
    }
    assert!(worst < 0.2, "{worst}");
}

fn app() -> App {
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .set(WindowPlugin {
                primary_window: None,
                exit_condition: ExitCondition::DontExit,
                ..default()
            })
            .set(RenderPlugin {
                render_creation: RenderCreation::Automatic(Box::default()),
                synchronous_pipeline_compilation: true,
                ..default()
            })
            .disable::<WinitPlugin>()
            .disable::<bevy::audio::AudioPlugin>()
            .disable::<PipelinedRenderingPlugin>(),
    )
    .add_plugins(InterfacePlugin)
    .insert_resource(ClearColor(Color::srgb_u8(GREY, GREY, GREY)));
    let deadline = Instant::now() + Duration::from_secs(20);
    while app.plugins_state() != PluginsState::Ready {
        assert!(Instant::now() < deadline, "the renderer did not start");
        bevy::tasks::tick_global_task_pools_on_main_thread();
        std::thread::sleep(Duration::from_millis(10));
    }
    app.finish();
    app.cleanup();
    app
}

#[test]
#[ignore = "needs the game and a graphics card"]
fn the_graphics_card_shows_what_the_painter_paints() {
    let mut app = app();
    let size = Extent3d {
        width: SIZE[0],
        height: SIZE[1],
        ..default()
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let usage = RenderAssetUsages::default();
    let mut image = Image::new_fill(size, TextureDimension::D2, &[0; 4], format, usage);
    image.texture_descriptor.usage |= bevy::render::render_resource::TextureUsages::COPY_SRC
        | bevy::render::render_resource::TextureUsages::RENDER_ATTACHMENT;
    let target = app.world_mut().resource_mut::<Assets<Image>>().add(image);
    app.world_mut().spawn((
        Camera3d::default(),
        ShowsInterface,
        RenderTarget::Image(target.clone().into()),
        Msaa::Off,
        bevy::core_pipeline::tonemapping::Tonemapping::None,
    ));
    for name in MOVIES {
        let screen = screen(name);
        let expected = over_grey(&whole(&screen));
        // It stands still, so that both show the same moment.
        *app.world_mut().resource_mut::<Screen>() = screen;
        app.world_mut().resource_mut::<Screen>().layers[0].waited = f32::MIN;
        for _ in 0..6 {
            app.update();
        }
        let (sender, receiver) = mpsc::channel::<Image>();
        app.world_mut()
            .spawn(Screenshot::image(target.clone()))
            .observe(move |event: On<ScreenshotCaptured>| {
                sender.send(event.image.clone()).unwrap();
            });
        let deadline = Instant::now() + Duration::from_secs(20);
        let shown = loop {
            app.update();
            if let Ok(image) = receiver.try_recv() {
                break image;
            }
            assert!(Instant::now() < deadline, "no picture came");
            std::thread::sleep(Duration::from_millis(5));
        };
        let shown = shown.try_into_dynamic().unwrap().to_rgb8();
        let shown: Vec<_> = shown
            .pixels()
            .map(|pixel| pixel.0.map(|part| f32::from(part) / 255.0))
            .collect();
        save(&format!("card-{name}"), &shown);
        let (mean, most) = differences(&shown, &expected);
        println!("{name}: differs {mean} {most}");
        assert!(mean < 0.3, "{name}");
    }
}
