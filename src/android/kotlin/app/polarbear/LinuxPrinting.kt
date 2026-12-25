package app.polarbear

import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Context
import android.graphics.pdf.PdfRenderer
import android.os.Bundle
import android.os.CancellationSignal
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.print.PageRange
import android.print.PrintAttributes
import android.print.PrintDocumentAdapter
import android.print.PrintDocumentInfo
import android.print.PrintManager
import android.util.Log
import android.widget.Toast
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException
import java.util.concurrent.Executors
import kotlin.math.abs

/**
 * What Linux apps print, on Android's print screen. The guest end is
 * assets/portal-printer.py, which is the desktop's only printer.
 */
internal object LinuxPrinting {
    private const val TAG = "LinuxPrinting"
    private const val CHANNEL_ID = "portal-printing"
    private const val NOTIFICATION_TAG = "print"
    private const val MAX_TITLE = 120
    // Left for Android and the desktop when a document doesn't end.
    private const val KEEP_FREE = 512L shl 20
    // Paper sizes in PDFs are rounded, in points.
    private const val SAME_PAPER = 4

    private val main = Handler(Looper.getMainLooper())
    private val worker = Executors.newSingleThreadExecutor { Thread(it, "linux-printing").apply { isDaemon = true } }

    private class Document(val file: File, val title: String, val pages: Int, val paper: PrintAttributes.MediaSize?)

    // UI thread only. Android prints only from an app on the screen.
    private val waiting = ArrayDeque<Document>()
    private var activity: Activity? = null

    private fun directory(context: Context) = File(context.cacheDir, "print")

    private fun file(context: Context, job: Long) = File(directory(context), "$job.pdf")

    /** What an earlier process was still receiving is of no use to anyone. */
    fun start(context: Context) {
        val app = context.applicationContext
        worker.execute { directory(app).deleteRecursively() }
        context.getSystemService(NotificationManager::class.java)?.cancel(NOTIFICATION_TAG, 0)
    }

    /** The next piece of a document. */
    fun receive(context: Context, job: Long, piece: ByteArray) {
        worker.execute {
            val file = file(context, job)
            try {
                val directory = directory(context).apply { mkdirs() }
                if (directory.usableSpace < KEEP_FREE) throw IOException("storage is full")
                FileOutputStream(file, true).use { it.write(piece) }
            } catch (error: IOException) {
                Log.w(TAG, "Could not keep a document to print", error)
                // Pieces that still come start a file with no beginning, which can't be read.
                file.delete()
            }
        }
    }

    /** The end of a document, [whole] unless the app gave up on it. */
    fun finish(context: Context, job: Long, title: String, whole: Boolean) {
        worker.execute {
            val file = file(context, job)
            if (!whole) {
                file.delete()
                return@execute
            }
            val document = describe(file, title)
            if (document == null) {
                file.delete()
                main.post { Toast.makeText(context, "Portal couldn’t read what a Linux app printed", Toast.LENGTH_LONG).show() }
                return@execute
            }
            main.post {
                waiting.addLast(document)
                if (activity != null) printNext() else notify(context, document)
            }
        }
    }

    private fun describe(file: File, title: String): Document? {
        val name = title.replace('/', ' ').trim().removeSuffix(".pdf").take(MAX_TITLE).ifEmpty { "Document" }
        return try {
            PdfRenderer(ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY)).use { pdf ->
                if (pdf.pageCount == 0) return null
                val paper = pdf.openPage(0).use { paper(it.width, it.height) }
                Document(file, name, pdf.pageCount, paper)
            }
        } catch (error: IOException) {
            Log.w(TAG, "Could not read a document to print", error)
            null
        } catch (error: SecurityException) {
            // Locked with a password, which the print service asks about or not.
            Document(file, name, PrintDocumentInfo.PAGE_COUNT_UNKNOWN, null)
        } catch (error: IllegalStateException) {
            // A damaged page.
            Log.w(TAG, "Could not read a document to print", error)
            null
        }
    }

    /** The paper a page of this size in points was made for. Android starts with it. */
    private fun paper(width: Int, height: Int): PrintAttributes.MediaSize? {
        val sizes = listOf(
            PrintAttributes.MediaSize.ISO_A4, PrintAttributes.MediaSize.NA_LETTER, PrintAttributes.MediaSize.NA_LEGAL,
            PrintAttributes.MediaSize.ISO_A3, PrintAttributes.MediaSize.ISO_A5, PrintAttributes.MediaSize.ISO_A6,
            PrintAttributes.MediaSize.NA_INDEX_4X6,
        )
        fun matches(size: PrintAttributes.MediaSize) =
            abs(size.widthMils * 72 / 1000 - width) <= SAME_PAPER && abs(size.heightMils * 72 / 1000 - height) <= SAME_PAPER
        return sizes.firstOrNull(::matches) ?: sizes.map { it.asLandscape() }.firstOrNull(::matches)
    }

    fun resumed(host: Activity) {
        activity = host
        host.getSystemService(NotificationManager::class.java)?.cancel(NOTIFICATION_TAG, 0)
        printNext()
    }

    fun paused(host: Activity) {
        if (activity === host) activity = null
    }

    /** One at a time: the print screen covers Portal, whose return brings the next. */
    private fun printNext() {
        val host = activity ?: return
        val document = waiting.removeFirstOrNull() ?: return
        val attributes = PrintAttributes.Builder()
            .setColorMode(PrintAttributes.COLOR_MODE_COLOR)
            .apply { document.paper?.let(::setMediaSize) }
            .build()
        try {
            val printing = host.getSystemService(PrintManager::class.java) ?: throw IllegalStateException("no print service")
            printing.print(document.title, Adapter(document), attributes)
        } catch (error: RuntimeException) {
            Log.w(TAG, "Android can't print here", error)
            document.file.delete()
            Toast.makeText(host, "Android can’t print on this device", Toast.LENGTH_LONG).show()
        }
    }

    private class Adapter(private val document: Document) : PrintDocumentAdapter() {
        override fun onLayout(
            old: PrintAttributes?, new: PrintAttributes, cancel: CancellationSignal, callback: LayoutResultCallback, extras: Bundle?,
        ) {
            // The app laid it out already. The print service fits it to the paper.
            val info = PrintDocumentInfo.Builder(document.title)
                .setContentType(PrintDocumentInfo.CONTENT_TYPE_DOCUMENT)
                .setPageCount(document.pages)
                .build()
            callback.onLayoutFinished(info, false)
        }

        override fun onWrite(
            pages: Array<out PageRange>, destination: ParcelFileDescriptor, cancel: CancellationSignal, callback: WriteResultCallback,
        ) {
            worker.execute {
                try {
                    FileInputStream(document.file).use { input ->
                        // Android closes this one itself.
                        val output = FileOutputStream(destination.fileDescriptor)
                        val buffer = ByteArray(256 shl 10)
                        while (!cancel.isCanceled) {
                            val count = input.read(buffer)
                            if (count < 0) break
                            output.write(buffer, 0, count)
                        }
                    }
                    if (cancel.isCanceled) callback.onWriteCancelled()
                    else callback.onWriteFinished(arrayOf(PageRange.ALL_PAGES))
                } catch (error: IOException) {
                    Log.w(TAG, "Could not hand over a document to print", error)
                    callback.onWriteFailed(null)
                }
            }
        }

        override fun onFinish() {
            worker.execute { document.file.delete() }
        }
    }

    /** Printed from a desktop on a monitor, with another app on this screen. */
    private fun notify(context: Context, document: Document) {
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        if (manager.getNotificationChannel(CHANNEL_ID) == null) {
            manager.createNotificationChannel(
                NotificationChannel(CHANNEL_ID, "Printing", NotificationManager.IMPORTANCE_HIGH),
            )
        }
        val notification = Notification.Builder(context, CHANNEL_ID)
            .setSmallIcon(portalNotificationSmallIcon(context))
            .setContentTitle(document.title)
            .setContentText("Tap to print it from Portal")
            .setContentIntent(DesktopBridge.openPortal(context))
            .setAutoCancel(true)
            .build()
        try {
            manager.notify(NOTIFICATION_TAG, 0, notification)
        } catch (error: RuntimeException) {
            Log.w(TAG, "Android refused a notification", error)
        }
    }
}
