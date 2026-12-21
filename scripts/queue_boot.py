"""Check one structured boot record without printing unrelated log data."""

import json
import sys


def contains_record(lines, expected):
    for line in lines:
        try:
            record = json.loads(line)
        except json.JSONDecodeError:
            continue
        if isinstance(record, dict) and all(
            type(record.get(key)) is type(value) and record[key] == value
            for key, value in expected.items()
        ):
            return True
    return False


if __name__ == "__main__":
    with open(sys.argv[1], encoding="utf-8", errors="replace") as log:
        sys.exit(0 if contains_record(log, json.loads(sys.argv[2])) else 1)
