-- Avatar display files retain a link to the untouched uploaded source.
ALTER TABLE files ADD COLUMN original_file_id TEXT REFERENCES files(id);
-- NULL means an existing PNG emoji; new uploads record their chosen format.
ALTER TABLE custom_emojis ADD COLUMN image_extension TEXT;
