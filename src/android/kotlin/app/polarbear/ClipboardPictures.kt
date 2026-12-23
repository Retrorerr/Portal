package app.polarbear

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.database.Cursor
import android.database.MatrixCursor
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageDecoder
import android.net.Uri
import android.os.Build
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import android.util.Log
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileNotFoundException
import java.io.IOException
import java.nio.ByteBuffer
import java.util.concurrent.Executors
import org.json.JSONObject

/**
 * Copied pictures between Android and the Linux desktop, both ways. Android
 * passes a picture around as an address, so this also serves the one copied
 * in Linux to the app it is pasted into. Copied text is in clipboard.rs.
 */
class ClipboardPictures : ContentProvider() {
    override fun onCreate() = true

    override fun getType(uri: Uri) = MIME_PNG

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor {
        if (mode != "r") throw FileNotFoundException("read only")
        return ParcelFileDescriptor.open(file(uri), ParcelFileDescriptor.MODE_READ_ONLY)
    }

    override fun query(uri: Uri, projection: Array<String>?, selection: String?, args: Array<String>?, order: String?): Cursor {
        val file = file(uri)
        val columns = projection ?: arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        return MatrixCursor(columns).apply {
            addRow(columns.map {
                when (it) {
                    OpenableColumns.DISPLAY_NAME -> "Copied picture.png"
                    OpenableColumns.SIZE -> file.length()
                    else -> null
                }
            })
        }
    }

    /** Only names this object gave out exist here, so none can lead elsewhere. */
    private fun file(uri: Uri): File {
        val name = uri.lastPathSegment.orEmpty()
        val file = directory(context!!).listFiles()?.firstOrNull { it.name == name }
        return file ?: throw FileNotFoundException("no longer on the clipboard")
    }

    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun update(uri: Uri, values: ContentValues?, selection: String?, args: Array<String>?) = 0
    override fun delete(uri: Uri, selection: String?, args: Array<String>?) = 0

    companion object {
        private const val TAG = "ClipboardPictures"
        private const val MIME_PNG = "image/png"
        private const val SENSITIVE = "android.content.extra.IS_SENSITIVE"
        private const val MAX_READ = 64 shl 20
        private const val MAX_PNG = 32 shl 20
        private const val MAX_SIDE = 4096

        private val worker = Executors.newSingleThreadExecutor { Thread(it, "clipboard-pictures").apply { isDaemon = true } }
        // The Android copy last passed on or passed over, by its time.
        private var handled = 0L

        private fun directory(context: Context) = File(context.cacheDir, "clipboard")

        private fun authority(context: Context) = "${context.packageName}.pictures"

        private fun owner(): String? =
            Workspaces.state.value.activeWorkspace()?.let { "${it.id}/${it.createdUnix}" }

        fun copiedInLinux(context: Context, png: ByteArray) {
            worker.execute {
                val owner = owner() ?: return@execute
                try {
                    val directory = directory(context).apply { mkdirs() }
                    // A new name each time: apps remember pictures by address.
                    val file = File(directory, "${System.currentTimeMillis()}.png")
                    file.writeBytes(png)
                    val uri = Uri.Builder().scheme("content").authority(authority(context)).appendPath(file.name).build()
                    val clip = ClipData(ClipDescription("Portal", arrayOf(MIME_PNG)), ClipData.Item(uri))
                    if (ClipboardWatch.allow(context, owner, true, clip)) {
                        context.getSystemService(ClipboardManager::class.java)?.setPrimaryClip(clip)
                        ClipboardWatch.pictureCopied()
                    }
                    directory.listFiles()?.filter { it != file }?.forEach { it.delete() }
                } catch (error: IOException) {
                    Log.w(TAG, "Could not keep a picture copied in Linux", error)
                } catch (error: RuntimeException) {
                    Log.w(TAG, "Android refused a picture copied in Linux", error)
                }
            }
        }

        /** A new desktop has none of what the last one was given. */
        fun desktopStarted(context: Context) {
            worker.execute { handled = 0L }
            androidMayHaveCopied(context)
        }

        /** Cheap when there is nothing new: only the clip's description is read. */
        fun androidMayHaveCopied(context: Context) {
            if (!DesktopBridge.connected) return
            worker.execute {
                try {
                    val manager = context.getSystemService(ClipboardManager::class.java) ?: return@execute
                    // Null while another app has the focus. Focus asks again.
                    val description = manager.primaryClipDescription ?: return@execute
                    if (description.timestamp == handled) return@execute
                    val picture = description.hasMimeType("image/*") && !description.hasMimeType("text/plain")
                    val owner = owner() ?: return@execute
                    if (!picture || description.extras?.getBoolean(SENSITIVE) == true) {
                        handled = description.timestamp
                        return@execute
                    }
                    if (!ClipboardWatch.enabled(context, owner, false)) return@execute
                    val clip = manager.primaryClip ?: return@execute
                    handled = clip.description.timestamp
                    val uri = clip.getItemAt(0)?.uri ?: return@execute
                    if (uri.authority == authority(context) || !ClipboardWatch.allow(context, owner, false, clip)) return@execute
                    val data = read(context, uri) ?: return@execute
                    DesktopBridge.send(JSONObject().put("type", "image"), asPng(data) ?: return@execute)
                    ClipboardWatch.pictureCopied()
                } catch (error: IOException) {
                    Log.w(TAG, "Could not read the picture copied in Android", error)
                } catch (error: RuntimeException) {
                    // The app that owns it decides who may read it, and may be gone.
                    Log.w(TAG, "Could not read the picture copied in Android", error)
                }
            }
        }

        private fun read(context: Context, uri: Uri): ByteArray? =
            context.contentResolver.openInputStream(uri)?.use { input ->
                val output = ByteArrayOutputStream()
                val buffer = ByteArray(64 shl 10)
                while (true) {
                    val count = input.read(buffer)
                    if (count < 0) return output.toByteArray()
                    if (output.size() + count > MAX_READ) return null
                    output.write(buffer, 0, count)
                }
                null
            }

        /** Linux apps agree on PNG and little else. */
        private fun asPng(data: ByteArray): ByteArray? {
            val png = data.size > 8 && data[0] == 0x89.toByte() && data[1] == 'P'.code.toByte()
            if (png && data.size <= MAX_PNG) return data
            val bitmap = decode(data) ?: return null
            val output = ByteArrayOutputStream()
            bitmap.compress(Bitmap.CompressFormat.PNG, 100, output)
            bitmap.recycle()
            return output.toByteArray().takeIf { it.size <= MAX_PNG }
        }

        private fun decode(data: ByteArray): Bitmap? {
            fun sample(width: Int, height: Int): Int {
                var sample = 1
                while (maxOf(width, height) / sample > MAX_SIDE) sample *= 2
                return sample
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                // Also turns a photo the way its camera was held.
                return ImageDecoder.decodeBitmap(ImageDecoder.createSource(ByteBuffer.wrap(data))) { decoder, info, _ ->
                    decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                    decoder.setTargetSampleSize(sample(info.size.width, info.size.height))
                }
            }
            val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            BitmapFactory.decodeByteArray(data, 0, data.size, bounds)
            return BitmapFactory.decodeByteArray(data, 0, data.size, BitmapFactory.Options().apply {
                inSampleSize = sample(bounds.outWidth, bounds.outHeight)
            })
        }
    }
}
