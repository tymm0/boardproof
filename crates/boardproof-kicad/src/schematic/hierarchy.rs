use super::*;
use boardproof_sexpr::Document;

pub(super) const INSTANCE_LIMIT: usize = 4096;

pub(super) struct Hierarchy<'a> {
    pub files: Vec<(PathBuf, Document<'a>)>,
    pub references: BTreeMap<PathBuf, usize>,
    pub aliases: bus::Aliases,
}

impl<'a> Hierarchy<'a> {
    pub fn read(
        directory: &SheetDirectory<'_>,
        roots: &[Sheet],
        mut aliases: bus::Aliases,
        mut read_document: impl FnMut(&Path, &Path) -> std::result::Result<Document<'a>, KicadLoadError>,
        limit: usize,
    ) -> std::result::Result<Self, KicadLoadError> {
        let mut files = Vec::new();
        let mut by_file = BTreeMap::new();
        let mut references = BTreeMap::new();
        let mut children = Vec::new();
        let mut pending: Vec<_> = roots.iter().map(|s| s.file.clone()).collect();
        while let Some(reference) = pending.pop() {
            if references.contains_key(&reference) {
                continue;
            }
            let (canonical, file) = directory.resolve(&reference)?;
            let index = *by_file.entry(canonical.clone()).or_insert(files.len());
            references.insert(reference, index);
            if index < files.len() {
                continue;
            }
            if index == limit {
                return Err(budget_error(&file, limit));
            }
            let doc = read_document(&canonical, &file)?;
            let mut sheets = Vec::new();
            if let Some(root) = doc.roots().next() {
                for n in root.children() {
                    if n.is_list("bus_alias") {
                        let name = text_arg(n, 0).map_err(|e| syntax_error(&file, e))?;
                        let members = required(n, "members").map_err(|e| syntax_error(&file, e))?;
                        aliases.insert(
                            name.into(),
                            members
                                .children()
                                .skip(1)
                                .filter_map(Node::text)
                                .map(str::to_owned)
                                .collect(),
                        );
                    } else if n.is_list("sheet") {
                        if let Some((_, child)) = properties(n)
                            .into_iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case("Sheetfile"))
                        {
                            sheets.push(file.parent().unwrap_or(Path::new(".")).join(child));
                        }
                    }
                }
            }
            pending.extend(sheets.iter().cloned());
            children.push(sheets);
            files.push((file, doc));
        }
        let edges = children
            .into_iter()
            .map(|row| row.into_iter().map(|p| references[&p]).collect())
            .collect::<Vec<_>>();
        let root_ids = roots.iter().map(|s| references[&s.file]);
        validate(&edges, root_ids, limit).map_err(|failure| match failure {
            Failure::Cycle(id) => syntax_error(
                &files[id].0,
                ParseError::at(Span::new(1, 1, 0), "circular sheet reference"),
            ),
            Failure::Budget => budget_error(&roots[0].file, limit),
        })?;
        Ok(Self {
            files,
            references,
            aliases,
        })
    }
}

fn budget_error(file: &Path, limit: usize) -> KicadLoadError {
    syntax_error(
        file,
        ParseError::at(
            Span::new(1, 1, 0),
            format!("sheet hierarchy exceeds {limit} instances"),
        ),
    )
}

#[derive(Debug, PartialEq, Eq)]
enum Failure {
    Cycle(usize),
    Budget,
}

// Count paths through the file DAG before allocating any instance, including
// repeated edges to the same file and files that are also top-level roots.
fn validate(
    edges: &[Vec<usize>],
    roots: impl Iterator<Item = usize>,
    limit: usize,
) -> std::result::Result<(), Failure> {
    let mut parents = vec![0; edges.len()];
    let mut instances = vec![0_usize; edges.len()];
    for &child in edges.iter().flatten() {
        parents[child] += 1;
    }
    for root in roots {
        instances[root] += 1;
    }
    let mut ready = (0..edges.len())
        .filter(|&i| parents[i] == 0)
        .collect::<Vec<_>>();
    let mut total = 0_usize;
    while let Some(id) = ready.pop() {
        total = total.saturating_add(instances[id]);
        for &child in &edges[id] {
            instances[child] = instances[child].saturating_add(instances[id]);
            parents[child] -= 1;
            if parents[child] == 0 {
                ready.push(child);
            }
        }
    }
    if let Some(id) = parents.iter().position(|&n| n != 0) {
        return Err(Failure::Cycle(id));
    }
    if total > limit {
        return Err(Failure::Budget);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_channel_sheet_is_read_and_parsed_once() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/compat/kicad8_hierarchical_multi_instance");
        let root = Sheet {
            file: dir.join("main.kicad_sch"),
            path: String::new(),
            name: String::new(),
            dnp: false,
            on_board: true,
            in_bom: true,
        };
        let inputs = [root];
        for limit in [2, 3] {
            let mut reads = BTreeMap::new();
            let mut storage = [String::new(), String::new()];
            let mut slots = storage.iter_mut();
            let cache = Hierarchy::read(
                &SheetDirectory::new(&dir).unwrap(),
                &inputs,
                BTreeMap::new(),
                |file, display| {
                    *reads.entry(file.to_owned()).or_insert(0) += 1;
                    let slot = slots.next().unwrap();
                    *slot = read(file)?;
                    parse(slot).map_err(|e| syntax_error(display, e))
                },
                limit,
            );
            assert_eq!(reads.len(), 2);
            assert!(reads.values().all(|&n| n == 1));
            if limit == 3 {
                assert_eq!(cache.unwrap().files.len(), 2);
            } else {
                assert!(
                    cache
                        .err()
                        .unwrap()
                        .to_string()
                        .contains("exceeds 2 instances")
                );
            }
        }
    }
    #[test]
    fn repeated_diamond_edges_are_charged_per_instance() {
        // Root -> two channels -> the same pair of connector sheets.
        let diamond = [vec![1, 1], vec![2, 3], vec![], vec![]];
        assert_eq!(validate(&diamond, [0].into_iter(), 7), Ok(()));
        assert_eq!(validate(&diamond, [0].into_iter(), 6), Err(Failure::Budget));
        assert_eq!(
            validate(&diamond, [0, 2].into_iter(), 7),
            Err(Failure::Budget)
        );
        assert!(matches!(
            validate(&[vec![1], vec![1]], [0].into_iter(), 1),
            Err(Failure::Cycle(_))
        ));
    }
}
