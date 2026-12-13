$ErrorActionPreference = "Stop"
$PSNativeCommandUseErrorActionPreference = $true
$sdk = "$env:LOCALAPPDATA\Android\Sdk"
$bt = "$sdk\build-tools\36.0.0"
$jar = "$sdk\platforms\android-36\android.jar"
$out = New-Item -ItemType Directory -Force "target/pad-engineering/native"
& "$bt\aapt2.exe" link -I $jar --manifest "$PSScriptRoot\AndroidManifest.xml" -o "$out\unsigned.apk"
javac --release 11 -classpath $jar -d "$out" "$PSScriptRoot\MotionControl.java"
$classes = (Get-ChildItem "$out\app\polarbear\motioncontrol\MotionControl*.class").FullName
& "$bt\d8.bat" --min-api 35 --lib $jar --output "$out" @classes
jar uf "$out\unsigned.apk" -C "$out" classes.dex
& "$bt\zipalign.exe" -f 4 "$out\unsigned.apk" "$out\aligned.apk"
& "$bt\apksigner.bat" sign --ks "$env:USERPROFILE\.android\debug.keystore" --ks-pass pass:android --out "$out\control.apk" "$out\aligned.apk"
