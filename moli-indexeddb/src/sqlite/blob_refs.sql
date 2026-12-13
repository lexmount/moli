-- These rows belong to the physical connection. They never survive a crash.
CREATE TEMP TABLE active_blob_refs(object_id INTEGER PRIMARY KEY);

CREATE TEMP TRIGGER unlink_record_object AFTER DELETE ON main.record_objects
BEGIN
    DELETE FROM external_objects WHERE object_id = OLD.object_id
        AND NOT EXISTS (SELECT 1 FROM record_objects WHERE object_id = OLD.object_id)
        AND NOT EXISTS (SELECT 1 FROM active_blob_refs WHERE object_id = OLD.object_id);
END;

CREATE TEMP TRIGGER release_blob AFTER DELETE ON active_blob_refs
BEGIN
    DELETE FROM external_objects WHERE object_id = OLD.object_id
        AND NOT EXISTS (SELECT 1 FROM record_objects WHERE object_id = OLD.object_id);
END;

CREATE TEMP TRIGGER reclaim_external_object AFTER DELETE ON main.external_objects
BEGIN
    DELETE FROM blob_chunks WHERE object_id = OLD.object_id;
    DELETE FROM handle_components WHERE object_id = OLD.object_id;
END;
