package org.rynthv.mobile;

import android.app.Activity;
import android.app.NativeActivity;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.widget.*;
import java.io.*;
import java.nio.file.Files;
import java.nio.charset.StandardCharsets;

public final class Launcher extends Activity {
    private static final int IMPORT_SFPK = 31;
    private Button importBank, start;
    private TextView importStatus;
    private boolean importing;
    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        LinearLayout layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.VERTICAL);
        int padding = Math.round(20 * getResources().getDisplayMetrics().density);
        layout.setPadding(padding, padding, padding, padding);
        ScrollView scroll = new ScrollView(this);
        scroll.addView(layout);
        setContentView(scroll);
        TextView title = new TextView(this);
        title.setText("RynthV · 图形后端");
        title.setTextSize(24);
        layout.addView(title);
        File file = new File(getFilesDir(), "graphics");
        String selected = "auto";
        try { selected = new String(Files.readAllBytes(file.toPath()), StandardCharsets.UTF_8); }
        catch (IOException ignored) { }
        RadioGroup group = new RadioGroup(this);
        group.setOrientation(RadioGroup.HORIZONTAL);
        layout.addView(group);
        String[] labels = {"自动", "Vulkan", "OpenGL ES"};
        String[] values = {"auto", "vulkan", "gles"};
        for (int i = 0; i < values.length; i++) {
            RadioButton button = new RadioButton(this);
            button.setText(labels[i]);
            button.setId(i + 1);
            group.addView(button);
            if (selected.equals(values[i])) group.check(i + 1);
        }
        importBank = new Button(this);
        importBank.setText("导入外部 SFPK 声库");
        layout.addView(importBank);
        importStatus = new TextView(this);
        importStatus.setText("选择 Downloads、SD 卡或其他文件提供器中的 .sfpk 文件；仅在本机安装。");
        layout.addView(importStatus);
        importBank.setOnClickListener(v -> {
            Intent pick = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            pick.addCategory(Intent.CATEGORY_OPENABLE);
            // Many document providers classify .sfpk as application/octet-stream.
            pick.setType("*/*");
            pick.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            try { startActivityForResult(pick, IMPORT_SFPK); }
            catch (android.content.ActivityNotFoundException e) { importStatus.setText("系统文件选择器不可用"); }
        });
        start = new Button(this);
        start.setText("进入编辑器");
        layout.addView(start);
        start.setOnClickListener(v -> {
            int index = Math.max(0, group.getCheckedRadioButtonId() - 1);
            try { Files.write(file.toPath(), values[index].getBytes(StandardCharsets.UTF_8)); }
            catch (IOException e) { Toast.makeText(this, e.toString(), Toast.LENGTH_LONG).show(); return; }
            start.setEnabled(false);
            importBank.setEnabled(false);
            start.setText("正在准备编辑器…");
            new Thread(() -> {
                try {
                    StarterContent.install(getAssets(), getFilesDir());
                    runOnUiThread(() -> {
                        if (!isDestroyed() && !isFinishing()) {
                            start.setEnabled(true);
                            importBank.setEnabled(true);
                            start.setText("进入编辑器");
                            startActivity(new Intent(this, NativeActivity.class));
                        }
                    });
                } catch (IOException e) {
                    runOnUiThread(() -> {
                        start.setEnabled(true);
                            importBank.setEnabled(true);
                        start.setText("重新进入编辑器");
                        Toast.makeText(this, "内置资源读取失败：" + e.getMessage(), Toast.LENGTH_LONG).show();
                    });
                }
            }, "starter-content").start();
        });
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request != IMPORT_SFPK || result != RESULT_OK || data == null || data.getData() == null || importing) return;
        Uri uri = data.getData();
        importing = true;
        importBank.setEnabled(false);
        start.setEnabled(false);
        importStatus.setText("正在读取并安装声库…");
        new Thread(() -> {
            String status;
            try (InputStream in = getContentResolver().openInputStream(uri)) {
                if (in == null) throw new IOException("无法打开选择的文件");
                SfpkInstaller.Result installed = SfpkInstaller.install(in, getFilesDir().toPath());
                status = (installed.alreadyInstalled ? "该声库已安装。" : "声库文件已导入。")
                    + "进入编辑器后，在「工程 / 声库 → 当前音轨声库」选择；是否可合成以引擎检查为准。";
            } catch (IOException | RuntimeException e) {
                status = "导入失败：" + e.getMessage();
            }
            final String message = status;
            runOnUiThread(() -> {
                if (isDestroyed() || isFinishing()) return;
                importing = false;
                importStatus.setText(message);
                importBank.setEnabled(true);
                start.setEnabled(true);
            });
        }, "sfpk-import").start();
    }
}
