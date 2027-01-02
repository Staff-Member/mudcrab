//! All movies that know each other. A movie can show parts of another one, most of all fonts.

use crate::{Movie, Part, PartId};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// A part with the movie that holds it.
#[derive(Debug, Clone)]
pub struct Found {
    pub movie: Arc<Movie>,
    pub id: PartId,
}

impl Found {
    pub fn part(&self) -> Option<&Part> {
        self.movie.parts.get(&self.id)
    }

    pub fn is(&self, other: &Self) -> bool {
        self.id == other.id && Arc::ptr_eq(&self.movie, &other.movie)
    }
}

/// The words of the interface. The game has one such file for each language.
const WORDS: &str = "translate_english.txt";

/// How many movies a part can be passed through before it counts as missing.
const DEEPEST: usize = 8;

#[derive(Debug, Clone, Default)]
pub struct Library {
    movies: HashMap<String, Arc<Movie>>,
    /// Names that the movies use for fonts, in small letters, with the names of the fonts.
    fonts: HashMap<String, String>,
    /// What stands for the words that begin with `$`, by their names in small letters.
    words: HashMap<String, String>,
}

/// The name of a file without its folders, in small letters. No two movies share one.
fn key(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    name.to_ascii_lowercase()
}

/// A file below the `interface` folder. Movies name others from there, and the list of fonts names
/// them with the folder. The movies of some parts are in a folder of their own.
fn place(path: &str) -> String {
    let path = path.replace('\\', "/").to_ascii_lowercase();
    path.strip_prefix("interface/").unwrap_or(&path).to_owned()
}

impl Library {
    /// Reads movies with the fonts and other movies that they need. `read` answers a file of the
    /// game's `interface` folder. What could not be read is told and left out.
    pub fn load(
        names: &[&str],
        mut read: impl FnMut(&str) -> Result<Vec<u8>, String>,
    ) -> (Self, Vec<String>) {
        let mut library = Self::default();
        let mut problems = Vec::new();
        let mut wanted: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        match read("fontconfig.txt") {
            Ok(config) => wanted.extend(library.read_fonts(&String::from_utf8_lossy(&config))),
            Err(problem) => problems.push(problem),
        }
        match read(WORDS) {
            Ok(words) => library.read_words(&words),
            Err(problem) => problems.push(problem),
        }
        let mut asked = HashSet::new();
        while let Some(path) = wanted.pop() {
            let name = key(&path);
            if !asked.insert(name.clone()) {
                continue;
            }
            let movie = read(&place(&path))
                .and_then(|bytes| Movie::read(&bytes).map_err(|error| format!("{name}: {error}")));
            match movie {
                Ok(movie) => {
                    let movie = library.add(&name, movie);
                    wanted.extend(movie.imports.iter().map(|import| import.movie.clone()));
                }
                Err(problem) => problems.push(problem),
            }
        }
        (library, problems)
    }

    pub fn add(&mut self, name: &str, movie: Movie) -> Arc<Movie> {
        let movie = Arc::new(movie);
        self.movies.insert(key(name), movie.clone());
        movie
    }

    pub fn movie(&self, name: &str) -> Option<&Arc<Movie>> {
        self.movies.get(&key(name))
    }

    /// A part by its number in a movie, wherever it really is.
    pub fn part(&self, movie: &Arc<Movie>, id: PartId) -> Option<Found> {
        let (mut movie, mut id) = (movie.clone(), id);
        for _ in 0..DEEPEST {
            if movie.parts.contains_key(&id) {
                return Some(Found { movie, id });
            }
            let (from, name) = movie.imports.iter().find_map(|import| {
                let mut parts = import.parts.iter();
                let (_, name) = parts.find(|(part, _)| *part == id)?;
                Some((&import.movie, name))
            })?;
            let other = self.movie(from)?.clone();
            id = *other.names.get(name)?;
            movie = other;
        }
        None
    }

    /// Reads which font stands for which name, as the game's `fontconfig.txt` says it:
    /// `map "$ConsoleFont" = "Arial" Normal`. Answers the movies that hold the fonts.
    pub fn read_fonts(&mut self, config: &str) -> Vec<String> {
        let mut movies = Vec::new();
        for line in config.lines() {
            let mut words = line.split('"');
            match (words.next().map(str::trim), words.next(), words.nth(1)) {
                (Some("fontlib"), Some(movie), _) => movies.push(movie.to_owned()),
                (Some("map"), Some(name), Some(font)) => {
                    self.fonts
                        .insert(name.to_ascii_lowercase(), font.to_owned());
                }
                _ => {}
            }
        }
        movies
    }

    /// Reads the words of a language: in each line a name that begins with `$`, a tab and the words.
    /// The game keeps them in UTF-16.
    pub fn read_words(&mut self, file: &[u8]) {
        let (pairs, _) = file.as_chunks();
        let text: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        let text = String::from_utf16_lossy(&text);
        for line in text.trim_start_matches('\u{feff}').lines() {
            if let Some((name, words)) = line.split_once('\t')
                && name.starts_with('$')
            {
                self.words
                    .insert(name.trim_end().to_lowercase(), words.to_owned());
            }
        }
    }

    /// What is shown for some text: the words that it names, or the text itself.
    pub fn words<'a>(&'a self, text: &'a str) -> &'a str {
        if !text.starts_with('$') {
            return text;
        }
        let words = self.words.get(&text.trim_end().to_lowercase());
        words.map_or(text, String::as_str)
    }

    /// The font that a part of a movie stands for. Most movies only name theirs.
    pub fn face(&self, movie: &Arc<Movie>, id: PartId) -> Option<Found> {
        let Some(found) = self.part(movie, id) else {
            // Brought in from a movie that only stands for the list of fonts.
            let mut imported = movie.imports.iter().flat_map(|import| &import.parts);
            let (_, name) = imported.find(|(known, _)| *known == id)?;
            return self.face_named(movie, name);
        };
        match found.part()? {
            Part::Face(face) if face.glyphs.is_empty() => {
                let other = self.face_named(movie, &face.name);
                other.or(Some(found))
            }
            Part::Face(_) => Some(found),
            _ => None,
        }
    }

    /// A font with letters by its own name or the one that the movies use for it.
    pub fn face_named(&self, movie: &Arc<Movie>, name: &str) -> Option<Found> {
        let real = self.fonts.get(&name.to_ascii_lowercase());
        let name = real.map_or(name, String::as_str);
        let has_letters = |part: &Part| match part {
            Part::Face(face) => !face.glyphs.is_empty() && face.name.eq_ignore_ascii_case(name),
            _ => false,
        };
        let all = [movie].into_iter().chain(self.movies.values());
        all.flat_map(|movie| movie.parts.iter().map(move |(id, part)| (movie, id, part)))
            .find(|(_, _, part)| has_letters(part))
            .map(|(movie, id, _)| Found {
                movie: movie.clone(),
                id: *id,
            })
    }

    /// A part by the name under which a movie gives it away or got it.
    pub fn named(&self, movie: &Arc<Movie>, name: &str) -> Option<Found> {
        if let Some(id) = movie.names.get(name) {
            return self.part(movie, *id);
        }
        let mut imported = movie.imports.iter().flat_map(|import| &import.parts);
        let (id, _) = imported.find(|(_, known)| known == name)?;
        self.part(movie, *id)
    }
}

#[cfg(test)]
mod tests {
    use super::place;

    #[test]
    fn files_are_found_from_the_interface_folder() {
        assert_eq!(place("Interface\\Fonts_EN.swf"), "fonts_en.swf");
        let parts = "inventory components/lists.swf";
        assert_eq!(place("Inventory Components\\Lists.swf"), parts);
    }
}
