"""Kotlin and Rust call each other by name; a mismatch only fails on a device."""
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ANDROID = ROOT / "src/android"

# What a parameter is on the Rust side. Everything else is an object.
KOTLIN = {"Boolean": "jboolean", "Byte": "jbyte", "Short": "jshort", "Char": "jchar",
          "Int": "jint", "Long": "jlong", "Float": "jfloat", "Double": "jdouble"}
JAVA = {name.lower(): value for name, value in KOTLIN.items()} | {"int": "jint", "char": "jchar"}
SIGNATURE = {"Z": "jboolean", "B": "jbyte", "S": "jshort", "C": "jchar", "I": "jint",
             "J": "jlong", "F": "jfloat", "D": "jdouble", "V": "void"}
RUST_PRIMITIVES = set(KOTLIN.values())

# Android's own methods that Rust calls. One that is neither here nor in Portal's
# sources is a mistake.
FRAMEWORK = set("""
addFlags(I)Landroid/content/Intent;
createChooser(Landroid/content/Intent;Ljava/lang/CharSequence;)Landroid/content/Intent;
get(I)Ljava/lang/Object;
get(Landroid/content/Context;)Landroid/view/ViewConfiguration;
getAbsolutePath()Ljava/lang/String;
getActiveNetwork()Landroid/net/Network;
getAddress()Ljava/net/InetAddress;
getApplicationInfo()Landroid/content/pm/ApplicationInfo;
getBoolean(Ljava/lang/String;)Z
getClassLoader()Ljava/lang/ClassLoader;
getConfiguration()Landroid/content/res/Configuration;
getContentResolver()Landroid/content/ContentResolver;
getDefault()Ljava/util/Locale;
getDefault()Ljava/util/TimeZone;
getDefaultDisplay()Landroid/view/Display;
getDescription()Landroid/content/ClipDescription;
getDestination()Landroid/net/IpPrefix;
getDisplayId()I
getDisplayMetrics()Landroid/util/DisplayMetrics;
getExtras()Landroid/os/PersistableBundle;
getFloat(Landroid/content/ContentResolver;Ljava/lang/String;F)F
getGateway()Ljava/net/InetAddress;
getID()Ljava/lang/String;
getItemAt(I)Landroid/content/ClipData$Item;
getItemCount()I
getLinkProperties(Landroid/net/Network;)Landroid/net/LinkProperties;
getLongPressTimeout()I
getMode()Landroid/view/Display$Mode;
getModeId()I
getPhysicalHeight()I
getPhysicalWidth()I
getPrefixLength()I
getPrimaryClip()Landroid/content/ClipData;
getRefreshRate()F
getResources()Landroid/content/res/Resources;
getScaledTouchSlop()I
getSupportedModes()[Landroid/view/Display$Mode;
getText()Ljava/lang/CharSequence;
getType()I
getWindowManager()Landroid/view/WindowManager;
hasMimeType(Ljava/lang/String;)Z
isActiveNetworkMetered()Z
isExternalStorageManager()Z
loadClass(Ljava/lang/String;)Ljava/lang/Class;
newPlainText(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;
newRawUri(Ljava/lang/CharSequence;Landroid/net/Uri;)Landroid/content/ClipData;
openOutputStream(Landroid/net/Uri;)Ljava/io/OutputStream;
put(Ljava/lang/String;Ljava/lang/Integer;)V
put(Ljava/lang/String;Ljava/lang/String;)V
putExtra(Ljava/lang/String;Landroid/os/Parcelable;)Landroid/content/Intent;
read([B)I
setClipData(Landroid/content/ClipData;)V
setPrimaryClip(Landroid/content/ClipData;)V
setType(Ljava/lang/String;)Landroid/content/Intent;
size()I
startActivity(Landroid/content/Intent;)V
toLanguageTag()Ljava/lang/String;
toString()Ljava/lang/String;
valueOf(I)Ljava/lang/Integer;
write([BII)V
""".split())


def split(parameters):
    """Top-level commas only: `Map<A, B>` and `(Int, Int) -> Unit` are one."""
    parts, depth, start = [], 0, 0
    parameters = parameters.replace("->", "  ")
    for index, char in enumerate(parameters):
        depth += (char in "<([{") - (char in ">)]}")
        if char == "," and depth == 0:
            parts.append(parameters[start:index])
            start = index + 1
    parts.append(parameters[start:])
    return [part.strip() for part in parts if part.strip()]


def balanced(text, start):
    """The text inside the bracket that opens at `start`, and where it ends."""
    depth = 0
    for index in range(start, len(text)):
        depth += (text[index] == "(") - (text[index] == ")")
        if depth == 0:
            return text[start + 1:index], index + 1
    raise AssertionError(f"unbalanced: {text[start:start + 80]}")


def without_comments(text):
    return re.sub(r"//[^\n]*|/\*.*?\*/", "", text, flags=re.S)


def kotlin_type(text):
    return KOTLIN.get(text.strip(), "object")


def kotlin_functions(text):
    """(position, name, native, parameters, return) of each function."""
    for match in re.finditer(r"([\w ]*)\bfun (?:<[^>]*> *)?(?:[\w.]+\.)?(\w+)\(", text):
        inside, end = balanced(text, match.end() - 1)
        parameters = split(re.sub(r"@\w+(\([^)]*\))?", "", inside))
        kinds = [kotlin_type(re.split(r"=", p.split(":", 1)[1])[0]) for p in parameters]
        tail = re.match(r"\s*:\s*([\w.]+\??)", text[end:])
        result = kotlin_type(tail.group(1)) if tail else "void"
        if result == "object" and tail.group(1) == "Unit":
            result = "void"
        # `fun x() = y` has no declared type to compare.
        if not tail and re.match(r"\s*=", text[end:]):
            result = None
        yield match.start(2), match.group(2), "external" in match.group(1).split(), kinds, result


def java_functions(text):
    pattern = r"((?:(?:public|private|protected|static|native|final|synchronized)\s+)+)([\w<>\[\].]+)\s+(\w+)\("
    for match in re.finditer(pattern, text):
        inside, _ = balanced(text, match.end() - 1)
        kinds = [JAVA.get(p.replace("final ", "").split()[0], "object") for p in split(inside)]
        result = "void" if match.group(2) == "void" else JAVA.get(match.group(2), "object")
        yield match.start(3), match.group(3), "native" in match.group(1).split(), kinds, result


def portal_functions():
    """Every function of Portal's Kotlin and Java, with the class it is in."""
    for path in sorted([*ANDROID.rglob("*.kt"), *ANDROID.rglob("*.java")]):
        text = without_comments(path.read_text(encoding="utf-8"))
        package = re.search(r"^package ([\w.]+)", text, re.M).group(1)
        classes = [(m.start(), m.group(1)) for m in
                   re.finditer(r"^(?=\S)(?:[\w@()\". ]+ )?(?:object|class|interface) (\w+)", text, re.M)]
        functions = java_functions(text) if path.suffix == ".java" else kotlin_functions(text)
        for position, name, native, kinds, result in functions:
            owner = [c for start, c in classes if start < position]
            yield f"{package}.{owner[-1] if owner else path.stem + 'Kt'}", name, native, kinds, result


def mangled(name):
    return name.replace("_", "_1").replace(".", "_")


def rust_type(text):
    last = re.sub(r"<.*", "", text.strip()).split("::")[-1]
    return last if last in RUST_PRIMITIVES else "object"


def signature_types(signature):
    inside, end = balanced(signature, 0)
    kinds = re.findall(r"\[+(?:L[^;]+;|\w)|L[^;]+;|\w", inside)
    return [SIGNATURE.get(k, "object") for k in kinds], SIGNATURE.get(signature[end:], "object")


class JniSurface(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.functions = list(portal_functions())
        cls.rust = {path: path.read_text(encoding="utf-8")
                    for path in sorted((ROOT / "src").rglob("*.rs"))}

    def test_every_native_function_exists_in_rust_with_the_same_types(self):
        exported = {}
        for text in self.rust.values():
            for match in re.finditer(r"fn (Java_\w+)(?:<[^>]*>)?\(", text):
                inside, end = balanced(text, match.end() - 1)
                kinds = [rust_type(p.split(":", 1)[1]) for p in split(without_comments(inside))]
                tail = re.match(r"\s*->\s*([\w:]+)", text[end:])
                exported[match.group(1)] = kinds[2:], rust_type(tail.group(1)) if tail else "void"
        declared = {f"Java_{mangled(owner)}_{mangled(name)}": (kinds, result)
                    for owner, name, native, kinds, result in self.functions if native}
        self.assertGreater(len(declared), 50)
        self.assertEqual(sorted(declared), sorted(exported))
        for symbol, types in declared.items():
            with self.subTest(symbol):
                self.assertEqual(types, exported[symbol])

    def test_every_method_rust_calls_exists_with_that_signature(self):
        ours = {}
        for _, name, _, kinds, result in self.functions:
            ours.setdefault(name, []).append((kinds, result))
        calls, unknown = 0, set()
        for text in self.rust.values():
            for name, signature in re.findall(r'"([\w<>]+)"\s*,\s*"(\([^"]*\)[^"\s]+)"', text):
                if name == "<init>" or name + signature in FRAMEWORK:
                    continue
                calls += 1
                kinds, result = signature_types(signature)
                if not any(kinds == k and r in (None, result) for k, r in ours.get(name, [])):
                    unknown.add(name + signature)
        self.assertEqual(sorted(unknown), [])
        self.assertGreater(calls, 30)


if __name__ == "__main__":
    unittest.main()
