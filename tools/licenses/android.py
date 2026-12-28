"""Run after Gradle resolves the release variant, from the repository root."""
from pathlib import Path
import re
import subprocess
import sys

report = subprocess.check_output([
    "./gradlew", "-q", "--no-configuration-cache", "-I",
    "../../tools/licenses/android.gradle", ":app:licenseArtifacts",
], cwd="apps/android", text=True)
packages = set()
for group, name, version in re.findall(r"^artifact (.*?):(.*?):(.*)$", report, re.M):
    packages.add(f"{group}:{name}:{version}")
if not packages:
    sys.exit("No Android runtime packages")
path = Path("tools/licenses/android.lock")
data = "\n".join(sorted(packages)) + "\n"
if "--write" in sys.argv:
    path.write_text(data)
elif path.read_text() != data:
    sys.exit("Review releaseRuntimeClasspath and regenerate android.lock")
