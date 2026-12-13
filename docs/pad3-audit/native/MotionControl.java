package app.polarbear.motioncontrol;

import android.app.Activity;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.HardwareBufferRenderer;
import android.graphics.RenderNode;
import java.util.concurrent.RejectedExecutionException;
import android.hardware.HardwareBuffer;
import android.hardware.SyncFence;
import android.os.Bundle;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import android.view.*;
import java.time.Duration;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

// Compare a hardware canvas, a fixed sprite, and a full-sized GPU-rendered
// HardwareBuffer pool. This app never attaches to Portal's desktop.
public final class MotionControl extends Activity implements SurfaceHolder.Callback {
    private final ExecutorService fences = Executors.newSingleThreadExecutor();
    // Logcat rate-limits high-rate callbacks on the Pad. Retain the short
    // run in memory and write only after the second gesture has drained.
    private final StringBuilder rows = new StringBuilder(128*1024);
    private int gestures;
    private synchronized void record(String row) {
        rows.append(row).append('\n');
    }
    private synchronized void save() {
        try (FileOutputStream out = openFileOutput("motion.txt", MODE_PRIVATE)) {
            out.write(rows.toString().getBytes(StandardCharsets.US_ASCII));
        } catch (IOException e) {
            throw new IllegalStateException(e);
        }
    }

    private SurfaceView view;
    private SurfaceControl child;
    private Bitmap bitmap;
    private final Paint paint = new Paint();
    private int x, origin, initial, last = Integer.MIN_VALUE, seq;
    private boolean layer, pool, valid, pending;
    private Slot[] slots;
    private int previousSubmission;
    private final class Slot {
        final HardwareBuffer buffer;
        final HardwareBufferRenderer renderer;
        final RenderNode root = new RenderNode("PadMotionFrame");
        boolean busy;
        Slot(int width, int height) {
            buffer = HardwareBuffer.create(width, height, HardwareBuffer.RGBA_8888, 1,
                HardwareBuffer.USAGE_GPU_COLOR_OUTPUT | HardwareBuffer.USAGE_GPU_SAMPLED_IMAGE
                | HardwareBuffer.USAGE_COMPOSER_OVERLAY);
            renderer = new HardwareBufferRenderer(buffer);
            root.setPosition(0, 0, width, height);
            renderer.setContentRoot(root);
        }
        void close() {
            renderer.close();
            buffer.close();
        }
    }
    private long sampled, dispatch;

    public void onCreate(Bundle state) {
        super.onCreate(state);
        layer = getIntent().getBooleanExtra("layer", false);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        WindowManager.LayoutParams params = getWindow().getAttributes();
        params.preferredRefreshRate = 144;
        getWindow().setAttributes(params);
        pool = getIntent().getBooleanExtra("pool", false);
        paint.setColor(0xff183346);
        view = new SurfaceView(this);
        view.getHolder().addCallback(this);
        setContentView(view);
        getWindow().getInsetsController().hide(WindowInsets.Type.systemBars());
    }

    public void onDestroy() {
        fences.shutdown();
        super.onDestroy();
    }

    public void surfaceCreated(SurfaceHolder holder) {
        valid = true;
        holder.getSurface().setFrameRate(144, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT);
    }

    public void surfaceChanged(SurfaceHolder holder, int format, int w, int h) {
        x = (w - 1576) / 2;
        last = Integer.MIN_VALUE;
        if (pool && child == null) {
            child = new SurfaceControl.Builder().setParent(view.getSurfaceControl())
                    .setName("PadMotionPool").setOpaque(true).build();
            slots = new Slot[getIntent().getIntExtra("slots",4)==6 ? 6 : 4];
            for (int i=0; i<slots.length; i++) slots[i] = new Slot(w,h);
        }
        if (layer && child == null) {
            child = new SurfaceControl.Builder().setParent(view.getSurfaceControl())
                    .setName("PadMotionSprite").setOpaque(true).build();
            Bitmap src = Bitmap.createBitmap(1576,1470,Bitmap.Config.ARGB_8888);
            src.eraseColor(paint.getColor());
            bitmap = src.copy(Bitmap.Config.HARDWARE,false);
            src.recycle();
            try (HardwareBuffer buffer = bitmap.getHardwareBuffer();
                 SurfaceControl.Transaction tx = new SurfaceControl.Transaction()) {
                tx.setBuffer(child,buffer,null,fence -> {
                    try (fence) { record("release " + fence.getSignalTime()); }
                }).setFrameRate(child,144,Surface.FRAME_RATE_COMPATIBILITY_DEFAULT).setLayer(child,1).setVisibility(child,true).apply();
            }
        }
        draw(holder);
    }

    public void surfaceDestroyed(SurfaceHolder holder) {
        valid = false;
        if (child != null) {
            try (SurfaceControl.Transaction tx = new SurfaceControl.Transaction()) {
                tx.reparent(child,null).apply();
            }
            if (slots != null) {
                for (Slot s: slots) if (!s.busy) s.close();
                slots = null;
            }
            child.release();
            child = null;
            bitmap = null;
        }
    }

    private void draw(SurfaceHolder holder) {
        Canvas canvas = holder.getSurface().lockHardwareCanvas();
        try {
            canvas.drawColor(0xff355164);
            if (!layer) canvas.drawRect(x,465,x+1576,1935,paint);
        } finally {
            holder.getSurface().unlockCanvasAndPost(canvas);
        }
    }

    public boolean onTouchEvent(MotionEvent e) {
        if (e.getActionMasked() == MotionEvent.ACTION_UP && ++gestures == 2) {
            view.postDelayed(this::save, 750);
        }
        int px = Math.round(e.getX());
        if (e.getActionMasked() == MotionEvent.ACTION_DOWN) {
            origin = px;
            initial = x;
            if (getIntent().getBooleanExtra("raw",false)) view.requestUnbufferedDispatch(e);
        }
        sampled = e.getEventTimeNanos();
        dispatch = System.nanoTime();
        x = e.getActionMasked() == MotionEvent.ACTION_CANCEL ? initial : initial + px - origin;
        int id = ++seq;
        record("input " + id + " " + sampled + " " + dispatch + " " + x);
        if (!pending) {
            pending = true;
            Choreographer.getInstance().postVsyncCallback(this::frame);
        }
        return true;
    }

    private void observe(SyncFence fence, Runnable action) {
        try {
            fences.execute(() -> { try (fence) { action.run(); } });
        } catch (RejectedExecutionException stopped) {
            fence.close();
        }
    }

    private void commit(SurfaceControl.Transaction tx, int id, long timeline) {
        tx.setFrameTimeline(timeline).addTransactionCompletedListener(getMainExecutor(), stats -> {
            SyncFence f = stats.getPresentFence();
            observe(f, () -> {
                f.await(Duration.ofMillis(100));
                record("present " + id + " " + f.getSignalTime());
            });
        }).apply();
    }

    private void render(Slot s, int id, int position, long sample, long now, long timeline) {
        SurfaceControl target = child;
        s.busy = true;
        Canvas canvas = s.root.beginRecording();
        canvas.drawColor(0xff355164);
        canvas.drawRect(position,465,position+1576,1935,paint);
        s.root.endRecording();
        s.renderer.obtainRenderRequest().draw(getMainExecutor(), result -> {
            try (SyncFence ready = result.getFence()) {
                if (target != child || id < previousSubmission ||
                        result.getStatus() != HardwareBufferRenderer.RenderResult.SUCCESS) {
                    // Never recycle a failed or out-of-order render.
                    s.close();
                    record("drop " + id);
                    return;
                }
                previousSubmission = id;
                try (SurfaceControl.Transaction tx = new SurfaceControl.Transaction()) {
                    tx.setLayer(target,1).setVisibility(target,true)
                      .setFrameRate(target,144,Surface.FRAME_RATE_COMPATIBILITY_DEFAULT)
                      .setBuffer(target,s.buffer,ready,release -> observe(release, () -> {
                          // Reuse is independent of the transaction's present fence.
                          boolean ok = !release.isValid() || release.await(Duration.ofMillis(250));
                          record("release " + id + " " + release.getSignalTime());
                          getMainExecutor().execute(() -> {
                              if (target != child || !ok) s.close();
                              else s.busy = false;
                          });
                      }));
                    commit(tx,id,timeline);
                }
                record("submit " + id + " " + sample + " " + now + " " +
                      System.nanoTime() + " " + position);
            }
        });
    }

    private void frame(Choreographer.FrameData data) {
        pending = false;
        if (!valid || last == x) return;
        last = x;
        int id = seq;
        long now = System.nanoTime();
        long timeline = data.getPreferredFrameTimeline().getVsyncId();
        if (pool) {
            for (Slot s: slots) if (!s.busy) {
                render(s,id,x,sampled,now,timeline);
                return;
            }
            record("starved " + id);
            last = Integer.MIN_VALUE;
            pending = true;
            Choreographer.getInstance().postVsyncCallback(this::frame);
            return;
        }
        if (layer) {
            try (SurfaceControl.Transaction tx = new SurfaceControl.Transaction()) {
                commit(tx.setPosition(child,x,465),id,timeline);
            }
        } else draw(view.getHolder());
        record("submit " + id + " " + sampled + " " + now + " " + System.nanoTime() + " " + x);
    }
}
