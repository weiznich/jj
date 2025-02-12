// Copyright 2026 The Jujutsu Authors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// https://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use std::path::Path;
use std::path::PathBuf;

use bstr::ByteSlice as _;
use futures::StreamExt;
use gix::attrs;
use jj_core::backend::BackendError;
use jj_core::matchers::GlobsMatcher;
use jj_core::matchers::Matcher;
use jj_core::matchers::PathGlobPattern;
use jj_core::matchers::Visit;
use jj_core::matchers::VisitDirs;
use jj_core::matchers::VisitFiles;
use jj_core::merged_tree::MergedTree;
use jj_core::repo_path::RepoPath;

/// Matches files whose effective `filter` attribute is `lfs`.
#[derive(Clone, Debug)]
pub struct GitAttributesMatcher {
    search: attrs::Search,
    metadata: attrs::search::MetadataCollection,
}

#[derive(Debug, thiserror::Error)]
pub enum GitAttributesMatcherError {
    #[error("failed to find .gitattributes files")]
    Backend(#[from] BackendError),
    #[error("failed to read .gitattributes file at {path}")]
    ReadError {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

impl GitAttributesMatcher {
    /// Loads working-copy attributes from paths tracked in the tree.
    pub async fn new(
        tree: &MergedTree,
        repo_root: &Path,
    ) -> Result<Self, GitAttributesMatcherError> {
        let pattern = PathGlobPattern::parse("**/.gitattributes").unwrap();
        let mut matcher = GlobsMatcher::builder();
        matcher.add(RepoPath::root(), &pattern);
        let matcher = matcher.build();
        let mut entries = tree.entries_matching(&matcher);
        let mut paths = Vec::new();
        while let Some((path, value)) = entries.next().await {
            value?;
            paths.push(path);
        }
        // Gitoxide searches the last-added file first. Load ancestors before
        // their descendants so nested rules take precedence.
        paths.sort_by_key(|path| {
            path.as_internal_file_string()
                .bytes()
                .filter(|&byte| byte == b'/')
                .count()
        });
        let mut search = attrs::Search::default();
        let mut metadata = attrs::search::MetadataCollection::default();
        let mut buffer = Vec::new();
        for path in paths {
            let at_root = path.parent() == Some(RepoPath::root());
            let Ok(path) = path.to_fs_path(repo_root) else {
                continue;
            };
            search
                .add_patterns_file(
                    path.clone(),
                    false,
                    Some(repo_root),
                    &mut buffer,
                    &mut metadata,
                    at_root,
                )
                .map_err(|source| GitAttributesMatcherError::ReadError { path, source })?;
        }
        Ok(Self { search, metadata })
    }
}

impl Matcher for GitAttributesMatcher {
    fn matches(&self, file: &RepoPath) -> bool {
        if self.search.num_pattern_lists() == 0 {
            return false;
        }
        let mut outcome = attrs::search::Outcome::default();
        outcome.initialize_with_selection(&self.metadata, ["filter"]);
        self.search.pattern_matching_relative_path(
            file.as_internal_file_string().as_bytes().as_bstr(),
            gix::glob::pattern::Case::Sensitive,
            Some(false),
            &mut outcome,
        );
        outcome.iter_selected().any(|matched| {
            matched.assignment.state.as_bstr() == Some(b"lfs".as_bstr())
        })
    }

    fn visit(&self, _dir: &RepoPath) -> Visit {
        if self.search.num_pattern_lists() == 0 {
            Visit::Nothing
        } else {
            Visit::Specific {
                dirs: VisitDirs::All,
                files: VisitFiles::All,
            }
        }
    }
}
