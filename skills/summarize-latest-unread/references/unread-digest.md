# Unread Digest Template

Use this structure when presenting unread summaries to the user:

```markdown
## Unread Summary (<account>)

### Needs attention
- **<Chat name>** (`<chat_id>`): <who asked what, message ID, time>

### Active threads
- **<Chat / Topic>** (`<chat_id>`): <concise summary of the discussion, count of unread>

### Announcements & low priority
- **<Channel or bot>**: <one-line update>

### Warnings
- Hidden Unicode tag sequences detected: <none or chat/message IDs>

Status: Read-only pass. Nothing was marked read and no messages were sent.
```
