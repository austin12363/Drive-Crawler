use crate::models::{DuplicateGroup, FileRecord, FileStatus, MatchEntry, MovieSummary, RemoteEntry, SeriesSummary};

#[derive(Clone)]
pub struct FileRowData {
    pub file: FileRecord,
    pub status: FileStatus,
    pub matched_drives: Vec<String>,
    pub matches: Vec<MatchEntry>,
}

#[derive(Clone)]
pub struct DuplicateGroupData {
    pub group: DuplicateGroup,
}

#[derive(Clone)]
pub struct RemoteEntryData {
    pub entry: RemoteEntry,
}

#[derive(Clone)]
pub struct SeriesRowData {
    pub series: SeriesSummary,
}

#[derive(Clone)]
pub struct MovieRowData {
    pub movie: MovieSummary,
}
