# Seafile reference: features and UI to model

Source: seahub web UI (`scratch/ref/seahub/frontend/src`, read 2026-12-19) and
Seafile's documented features. Phase numbers refer to `PLAN.md`. "Later" items are
out of v1.

## Look and feel
- Accent colour: `#ED7109` (seahub's most-used orange in `frontend/src/css`).
- Layout: top bar (logo, global search, notifications, avatar menu); collapsible
  left side nav; main pane with a title bar, toolbar and list or grid; a details
  panel that slides in on the right.
- Side nav (`pages/app/side-panel/*.js`): Files → My Libraries, Shared with me,
  Shared with all, Groups; Tools → Favorites, Activities, Share Admin (Libraries,
  Folders, Links); footer → Clients, Help, About.
- File table: checkbox, star, icon or thumbnail, name, hover actions (share,
  download, delete, more), size, modified. List and grid views. Breadcrumb path.
  Drag-and-drop upload with an upload progress dialog (`components/file-uploader`).

## v1 features
| Feature | Phase |
|---|---|
| Login, logout, sessions, admin-created users, password change | 2 |
| Create, rename, delete libraries; library list with size and modified | 3 |
| Folder browsing, breadcrumbs, list/grid view, sort | 3 |
| Upload (drag-and-drop, folders, resumable), download, folder as zip | 4 |
| New folder/file, rename, move, copy, delete, multi-select actions | 5 |
| Trash per library with restore; file history; library snapshots and restore | 6 |
| Previews: image, text/Markdown, PDF, audio, video; thumbnails | 7 |
| Groups; share library/folder to users and groups (read-only, read-write) | 8 |
| Share links (password, expiry, download count) and upload links | 9 |
| Encrypted libraries (end-to-end in the browser) | 10 |
| Admin: users, libraries, quotas, storage stats; favorites | 11 |

## Later (not v1)
WebDAV; desktop sync client; full-text content search; activities feed and
notifications; file tags and comments; online editing (Seafile uses OnlyOffice and
SeaDoc); wikis; OIDC/LDAP/SAML; 2FA; guest invitations; S3 backend; pack-file
backend; organizations (multi-tenant).
