//! All movies that know each other. A movie can show parts of another one, most of all fonts.

use crate::{Movie, Part, PartId};
use std::{collections::HashMap, sync::Arc};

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

/// How many movies a part can be passed through before it counts as missing.
const DEEPEST: usize = 8;

#[derive(Debug, Clone, Default)]
pub struct Library {
    movies: HashMap<String, Arc<Movie>>,
}

/// The name of a file without its folders, in small letters.
fn key(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    name.to_ascii_lowercase()
}

impl Library {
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
