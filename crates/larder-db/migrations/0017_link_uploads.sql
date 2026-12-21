-- Download links to folders may also take uploads (PLAN.md step 13.5,
-- D-060): visitors browse, download and add files.
ALTER TABLE share_links
    ADD COLUMN allows_upload boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT share_links_upload_on_downloads CHECK (NOT allows_upload OR kind = 'download');
