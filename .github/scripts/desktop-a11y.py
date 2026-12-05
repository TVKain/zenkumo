"""Reads the desktop app as a screen reader does, over AT-SPI (#137).

Signs in and unlocks, then visits every page. Typing and changing page
are done with the keyboard. Buttons are pressed through the action a
screen reader would use. On each screen it checks what Orca would say,
and lists everything missing before failing.

Usage: desktop-a11y.py <instance url> <user> <password> <passphrase> <tree file>
"""

import shutil
import subprocess
import sys
import time

import pyatspi

URL, USER, PASSWORD, PASSPHRASE, TREE_FILE = sys.argv[1:6]
NAMED_ROLES = {
    "button", "push button", "toggle button", "check box", "radio button",
    "entry", "password text", "spin button", "combo box", "tree item",
    "list item", "menu item", "link", "notification", "status bar", "alert",
    "heading", "slider",
}
problems = []
tree = open(TREE_FILE, "w", encoding="utf-8")


def app():
    desktop = pyatspi.Registry.getDesktop(0)
    for i in range(desktop.childCount):
        child = desktop.getChildAtIndex(i)
        if child is not None and child.name == "zenkumo-desktop":
            return child
    return None


def nodes(node, depth=0):
    yield depth, node
    try:
        children = [node.getChildAtIndex(i) for i in range(node.childCount)]
    except Exception:
        return
    for child in children:
        if child is not None:
            yield from nodes(child, depth + 1)


def states(node):
    return node.getState().getStates()


def describe(node):
    role, name = node.getRoleName(), node.name or ""
    said = f"{role} {name!r}"
    if node.description:
        said += f" ({node.description})"
    if role in ("entry", "password text"):
        try:
            text = node.queryText()
            typed = text.getText(0, text.characterCount)
            said += f" holds {typed!r}" if role == "entry" else f" holds {len(typed)} characters"
        except Exception:
            pass
    try:
        value = node.queryValue().currentValue
        said += f" value={value:g}"
    except Exception:
        pass
    marks = [
        word
        for word, state in (
            ("focusable", pyatspi.STATE_FOCUSABLE),
            ("focused", pyatspi.STATE_FOCUSED),
            ("selected", pyatspi.STATE_SELECTED),
            ("disabled", None),
        )
        if (state is None and pyatspi.STATE_SENSITIVE not in states(node)
            and role in NAMED_ROLES - {"heading", "status bar", "notification", "alert"})
        or (state is not None and state in states(node))
    ]
    return said + (f" [{', '.join(marks)}]" if marks else "")


def everything():
    root = app()
    return list(nodes(root)) if root else []


def find(test, what, timeout=30):
    end = time.time() + timeout
    while time.time() < end:
        for _, node in everything():
            try:
                if test(node):
                    return node
            except Exception:
                pass
        time.sleep(0.5)
    return None


def named(name, role=None):
    return lambda n: n.name == name and (role is None or n.getRoleName() == role)


def screen(title):
    """Writes the screen down and checks what holds on every screen."""
    time.sleep(1)
    for _ in range(20):
        all_nodes = everything()
        if any(n.getRoleName() == "frame" for _, n in all_nodes):
            break
        time.sleep(0.5)
    tree.write(f"\n===== {title}\n")
    for depth, node in all_nodes:
        tree.write("  " * depth + describe(node) + "\n")
    frames = [n for _, n in all_nodes if n.getRoleName() == "frame"]
    if not frames or frames[0].name != "Zenkumo":
        problems.append(f"{title}: the window is named {frames[0].name if frames else None!r}, not 'Zenkumo'")
    for _, node in all_nodes:
        if node.getRoleName() in NAMED_ROLES and not (node.name or "").strip():
            problems.append(f"{title}: a {node.getRoleName()} with no name")
    return all_nodes


def expect(all_nodes, title, test, what):
    if not any(test(n) for _, n in all_nodes):
        problems.append(f"{title}: {what}")


def heading(all_nodes, title, text):
    expect(all_nodes, title, named(text, "heading"), f"no heading {text!r}")


def type_into(name, text):
    node = find(named(name), name)
    if node is None:
        problems.append(f"no {name!r} to type into")
        return
    node.queryComponent().grabFocus()
    time.sleep(0.3)
    if pyatspi.STATE_FOCUSED not in states(node):
        problems.append(f"{name!r} doesn't take focus when a screen reader asks")
    subprocess.run(["xdotool", "key", "ctrl+a", "BackSpace"], check=True)
    subprocess.run(["xdotool", "type", "--delay", "5", text], check=True)


def press(name):
    node = find(named(name, "button"), name)
    if node is None:
        problems.append(f"no button {name!r} to press")
        return False
    node.queryAction().doAction(0)
    return True


def key(keys):
    subprocess.run(["xdotool", "key", keys], check=True)


def finish():
    tree.close()
    if problems:
        print(f"What a screen reader misses ({len(problems)}):")
        for problem in problems:
            print(f"  - {problem}")
        print(f"Every screen as read is in {TREE_FILE}.")
        sys.exit(1)
    print(f"Every screen reads in full. As read: {TREE_FILE}.")
    sys.exit(0)


if find(named("Instance address"), "the sign-in form") is None:
    problems.append("the sign-in form never appeared")
    screen("Start")
    finish()

# Sign in, first with a wrong Password.
s = screen("Sign in")
heading(s, "Sign in", "Sign in to your Instance")
type_into("Instance address", URL)
type_into("Name", USER)
type_into("Password", "not the password")
# Enter in the Password field signs in. Without a keychain, as on CI, the
# form runs past the window's bottom, and GPUI doesn't act on a screen
# reader's press of a button scrolled out of view.
key("Return")
if find(lambda n: "don't match" in (n.name or "") + (n.description or ""), "") is None:
    problems.append("Sign in: a wrong Password isn't said")
    # For the CI log: what the masked fields hold, shown.
    for _, n in everything():
        if n.name == "Show password" and n.getRoleName() == "button":
            n.queryAction().doAction(0)
    screen("Sign in, wrong Password not said, fields shown")
    subprocess.run(["import", "-window", "root", "desktop-a11y-sign-in.png"], check=False)
screen("Sign in, wrong Password")
# A wrong Password holds Sign in back for a moment.
time.sleep(2.5)
type_into("Password", PASSWORD)
key("Return")

# Unlock, first with a wrong Passphrase.
if find(named("Passphrase"), "") is None:
    problems.append("the Unlock screen never appeared")
    screen("After signing in")
    finish()
s = screen("Unlock")
heading(s, "Unlock", "The drive is locked")
type_into("Passphrase", "wrong")
press("Unlock")
if find(lambda n: "not this drive's Passphrase" in (n.name or "") + (n.description or ""), "") is None:
    problems.append("Unlock: a wrong Passphrase isn't said")
# A wrong Passphrase holds Unlock back for a moment.
time.sleep(2.5)
type_into("Passphrase", PASSPHRASE)
press("Unlock")

if find(named("Files", "heading"), "", timeout=20) is None:
    problems.append("the Files page never appeared after unlocking")
    screen("After unlocking")
    finish()

find(lambda n: (n.name or "").startswith("notes.txt, "), "")
s = screen("Files")
heading(s, "Files", "Files")
expect(s, "Files", lambda n: n.getRoleName() == "tree item" and n.name == "Files"
       and pyatspi.STATE_SELECTED in states(n), "the sidebar doesn't say Files is the page shown")
expect(s, "Files", named("Virtual Drive", "button"), "the breadcrumb doesn't say where the folder is")
expect(s, "Files", lambda n: (n.name or "").startswith("Photos, folder"), "the folder 'Photos' isn't said to be one")
expect(s, "Files", lambda n: (n.name or "").startswith("notes.txt, 6 B, modified"),
       "the file 'notes.txt' isn't said with its size and when it changed")
expect(s, "Files", lambda n: n.getRoleName() == "button" and (n.name or "").startswith("Name, A to Z"),
       "the Name header doesn't say how the folder is sorted")
# The list has the keyboard after unlocking: Down selects Photos, Enter opens it.
key("Down")
if find(named("Download Photos", "push button"), "", timeout=10) is None and \
        find(named("Download Photos", "button"), "", timeout=1) is None:
    problems.append("Files: the Download button doesn't say what it downloads")
key("Return")
if find(lambda n: (n.name or "").startswith("beach.jpg, "), "") is None:
    problems.append("Files: Enter on a selected folder doesn't open it")
s = screen("Files, in Photos")
if shutil.which("import"):
    subprocess.run(["import", "-window", "root", "desktop-a11y-files.png"], check=False)
expect(s, "Files, in Photos", named("Photos", "button"), "the breadcrumb doesn't say the folder is Photos")
expect(s, "Files, in Photos", named("Photos, 1 item", "list box"), "the list doesn't say its folder and how much is in it")

key("ctrl+2")
if find(named("Run Scrub"), "", timeout=20) is None:
    problems.append("the Overview never appeared")
    screen("Overview missing")
    finish()

s = screen("Overview")
# A picture of the page too, to see that its notice looks right.
if shutil.which("import"):
    subprocess.run(["import", "-window", "root", "desktop-a11y-overview.png"], check=False)
heading(s, "Overview", "Overview")
expect(s, "Overview", lambda n: n.getRoleName() == "tree item" and n.name == "Overview"
       and pyatspi.STATE_SELECTED in states(n), "the sidebar doesn't say Overview is the page shown")
expect(s, "Overview", lambda n: (n.name or "").startswith("Replication Factor: 1"), "the Replication Factor isn't said")

key("ctrl+3")
find(named("Add Storage Account"), "")
s = screen("Storage Accounts")
heading(s, "Storage Accounts", "Storage Accounts")
expect(s, "Storage Accounts", lambda n: "home-disk" in (n.name or "") and n.getRoleName() != "button",
       "the Storage Account 'home-disk' isn't said")
expect(s, "Storage Accounts", lambda n: n.getRoleName() == "button" and "home-disk" in (n.name or ""),
       "no button says it acts on 'home-disk'")

key("ctrl+4")
find(named("Sign out everywhere\u2026"), "")
time.sleep(1)
s = screen("Sign-ins")
heading(s, "Sign-ins", "Sign-ins")
for machine in ("laptop", "phone"):
    expect(s, "Sign-ins", lambda n, m=machine: (n.name or "").startswith(m + ", ")
           and n.getRoleName() != "button", f"the Sign-in on {machine!r} isn't said")
expect(s, "Sign-ins", lambda n: n.getRoleName() == "button" and (n.name or "").startswith("Sign out phone"),
       "no Sign out button names the computer it signs out")
expect(s, "Sign-ins", lambda n: ", this computer, last used " in (n.name or "")
       and n.getRoleName() == "list item", "which Sign-in is this computer isn't said")

key("ctrl+5")
find(named("Add User\u2026"), "")
s = screen("Users")
heading(s, "Users", "Users")
expect(s, "Users", lambda n: (n.name or "") == f"{USER}, the Owner, you" and n.getRoleName() != "button",
       "the Owner's row doesn't say who they are")

key("ctrl+6")
find(named("Change Passphrase"), "")
s = screen("Settings")
heading(s, "Settings", "Settings")
expect(s, "Settings", named("Replication Factor: 1", "status bar"),
       "the Replication Factor being set isn't said")

key("ctrl+2")
find(named("Run Scrub"), "")
if press("Run Scrub"):
    if find(lambda n: (n.name or "").startswith("Scrub done"), "", timeout=30) is None:
        problems.append("Overview: the end of a Scrub isn't said")
screen("Overview, after a Scrub")
finish()
