---
name: loop-queue
description: Tell a looped agent its PR was thrown out of the merge queue
for: loop-queue
---
[okena loop] GitHub took {pr} ({url}) out of the merge queue: {reason}.{checks}{log}

The queue tests your branch merged with the current `{base}` and the pull requests ahead of it, so this can fail while the PR's own checks are green. Bring `{base}` into this branch, find the cause, fix it and push; okena queues the PR again.

If your change is not the cause (a flaky test, an outage, another pull request), leave the branch as it is: say so with the evidence and stop. okena then puts the PR back in the queue as it was.
