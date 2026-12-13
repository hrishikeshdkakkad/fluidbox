-- Additive. No backfill: old RunSpecs never authorize raw export.
create table workspace_outputs (
    id uuid primary key,
    tenant_id uuid not null,
    session_id uuid not null,
    representation text not null check (representation in ('capture','patch')),
    status text not null default 'pending' check
      (status in ('pending','in_progress','complete','incomplete','failed','expired')),
    source text,
    reason text,
    failures integer not null default 0,
    verified bigint not null default 0,
    bytes bigint not null default 0,
    sha256 text,
    expires_at timestamptz,
    unique(tenant_id,session_id,representation),
    unique(tenant_id,id),
    foreign key (tenant_id,session_id) references sessions(tenant_id,id) on delete cascade
);
create index workspace_expiry on workspace_outputs(expires_at) where expires_at is not null;

-- Reserve a random object ID BEFORE PUT. A crash or expired lease cannot
-- strand an untracked object or overwrite a different attempt's bytes.
create table workspace_blocks (
    object_id uuid primary key,
    tenant_id uuid not null,
    output_id uuid not null,
    ordinal bigint not null,
    sha256 text not null,
    size int not null check(size between 1 and 1048576),
    verified boolean not null default false,
    created_at timestamptz not null default now(),
    foreign key (tenant_id,output_id) references workspace_outputs(tenant_id,id) on delete cascade
);
create unique index workspace_verified on workspace_blocks(output_id,ordinal) where verified;
create index workspace_staging on workspace_blocks(created_at) where not verified;

-- The baseline is metadata only. A null final entry denotes a deletion.
create table workspace_entries (
    tenant_id uuid not null,
    output_id uuid not null,
    entry_id text not null,
    initial jsonb,
    result jsonb,
    start_byte bigint,
    primary key(output_id,entry_id),
    foreign key (tenant_id,output_id) references workspace_outputs(tenant_id,id) on delete cascade
);

do $$
declare
    r text := coalesce(nullif(current_setting('fluidbox.runtime_role',true),''),'fluidbox_runtime');
    t text;
begin
    foreach t in array array['workspace_outputs','workspace_blocks','workspace_entries'] loop
        execute format('alter table %I enable row level security',t);
        execute format('alter table %I force row level security',t);
        execute format('create policy tenant_isolation on %I for all using (
          tenant_id::text = current_setting(''fluidbox.tenant_id'',true)
          or current_setting(''fluidbox.bypass'',true) = ''system_worker'')', t);
        if exists (select 1 from pg_roles where rolname=r) then
            execute format('grant select,insert,update,delete on %I to %I',t,r);
        end if;
    end loop;
end $$;
