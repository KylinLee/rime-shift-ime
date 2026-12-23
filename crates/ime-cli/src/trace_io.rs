use std::error::Error;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use intent_core::trace::TraceRecord;

pub fn read_records(path: &Path) -> Result<Vec<(usize, TraceRecord)>, Box<dyn Error>> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let mut records = Vec::new();
    for (index, line) in reader.lines().enumerate() {
        let line_number = index + 1;
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let record = serde_json::from_str::<TraceRecord>(&line)
            .map_err(|error| format!("{}:{line_number}: {error}", path.display()))?;
        records.push((line_number, record));
    }
    Ok(records)
}
