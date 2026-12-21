-- NULL leaves the existing harness default intact for old revisions.
ALTER TABLE agent_revisions ADD COLUMN reasoning_effort text
    CHECK (reasoning_effort IN ('none','low','medium','high','xhigh','max'));
