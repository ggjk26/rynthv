using System;
using System.IO;
using System.IO.Compression;
using System.Net;
using System.Diagnostics;
using System.Reflection;
using System.Security.Cryptography;
using System.Text;
using System.Threading.Tasks;
using System.Windows.Forms;
using System.Drawing;

// A regular, unelevated desktop bootstrapper. MSIX registration is handled
// by Windows; optional runtimes live outside the protected package directory.
internal sealed class Setup : Form {
    readonly CheckBox python = new CheckBox { Text = "Python 3.14 (official runtime)", AutoSize = true };
    readonly CheckBox cuda = new CheckBox { Text = "PyTorch CUDA 12.8 (Python 3.14, several GB)", AutoSize = true };
    readonly CheckBox dml = new CheckBox { Text = "PyTorch DirectML (separate Python 3.12 environment)", AutoSize = true };
    readonly CheckBox vst = new CheckBox { Text = "RynthV VST3 instrument (per-user DAW plug-in)", AutoSize = true };
    readonly CheckBox ara = new CheckBox { Text = "ARA2 extension (not available in this build)", AutoSize = true, Enabled = false };
    readonly Button install = new Button { Text = "Install selected components", AutoSize = true };
    readonly TextBox log = new TextBox { Multiline = true, ReadOnly = true, ScrollBars = ScrollBars.Vertical, Dock = DockStyle.Fill };
    readonly string root = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "RynthVRuntime");
    readonly string managerUrl = "https://www.python.org/ftp/python/pymanager/python-manager-26.2.msix";
    readonly string managerSha = "66F0370D3F47068916DBD35B2AFDC7CF72CBA57500E070844A6CA2AA43EC5D70";
    bool busy;
    static Assembly AssemblySelf { get { return Assembly.GetExecutingAssembly(); } }

    [STAThread] static int Main(string[] args) {
        if (args.Length == 1 && args[0] == "--verify-payload") return VerifyPayload();
        Application.EnableVisualStyles();
        Application.SetCompatibleTextRenderingDefault(false);
        Application.Run(new Setup());
        return 0;
    }
    static int VerifyPayload() {
        try {
            using (var msix = AssemblySelf.GetManifestResourceStream("RynthV.msix"))
            using (var archive = new ZipArchive(msix,ZipArchiveMode.Read)) {
                foreach (string name in new[] {"AppxManifest.xml","AppxSignature.p7x","rynthv.exe","rynthv-daw-render.exe"}) {
                    if (archive.GetEntry(name) == null) return 2;
                }
            }
            using (var vst = AssemblySelf.GetManifestResourceStream("RynthV.vst3.zip")) {
                if (vst != null) using (var archive = new ZipArchive(vst,ZipArchiveMode.Read)) {
                    bool found = false;
                    foreach (var entry in archive.Entries)
                        if (entry.FullName.Replace('\\','/') == "RynthV.vst3/Contents/x86_64-win/RynthV.vst3") found = true;
                    if (!found) return 3;
                }
            }
            return 0;
        } catch { return 1; }
    }
    Setup() {
        Text = "RynthV Setup"; ClientSize = new Size(690,510);
        MinimumSize = new Size(580,440); StartPosition = FormStartPosition.CenterScreen;
        var top = new FlowLayoutPanel { Dock = DockStyle.Top, Height = 228, FlowDirection = FlowDirection.TopDown, WrapContents = false, Padding = new Padding(16) };
        top.Controls.Add(new Label { Text = "RynthV  |  Windows installation", Font = new Font(Font.FontFamily,18), AutoSize = true });
        top.Controls.Add(new Label { Text = "MSIX application (required). All other components are optional.", AutoSize = true });
        foreach (var box in new[] { python,cuda,dml,vst,ara }) top.Controls.Add(box);
        vst.Enabled = Array.IndexOf(AssemblySelf.GetManifestResourceNames(),"RynthV.vst3.zip") >= 0;
        if (!vst.Enabled) vst.Text += " — not included";
        cuda.CheckedChanged += delegate { if (cuda.Checked) python.Checked = true; python.Enabled = !cuda.Checked && !busy; };
        top.Controls.Add(install);
        Controls.Add(log); Controls.Add(top);
        install.Click += async delegate {
            bool py = python.Checked, cu = cuda.Checked, dm = dml.Checked, vs = vst.Checked;
            busy = true; install.Enabled = false;
            foreach (var box in new[] {python,cuda,dml,vst}) box.Enabled = false;
            try {
                await Task.Run(() => Execute(py,cu,dm,vs));
                Log("Installation completed. Launch RynthV from Start. Select CUDA/DirectML and Auto-detect in Rendering settings if installed.");
                MessageBox.Show(this,"Installation completed.","RynthV",MessageBoxButtons.OK,MessageBoxIcon.Information);
            } catch (Exception e) {
                Log("ERROR: " + e.Message);
                MessageBox.Show(this,e.Message + "\nPreviously completed components remain installed. You may retry.","RynthV",MessageBoxButtons.OK,MessageBoxIcon.Error);
            } finally {
                busy = false; install.Enabled = true; cuda.Enabled = dml.Enabled = true; python.Enabled = !cuda.Checked;
                vst.Enabled = Array.IndexOf(AssemblySelf.GetManifestResourceNames(),"RynthV.vst3.zip") >= 0;
            }
        };
        FormClosing += delegate(object sender, FormClosingEventArgs e) {
            if (busy) { e.Cancel = true; MessageBox.Show(this,"A component is being installed. Close after it finishes."); }
        };
    }
    void Log(string text) {
        if (InvokeRequired) { BeginInvoke(new Action<string>(Log),text); return; }
        log.AppendText(text + Environment.NewLine);
    }
    static string Quote(string s) {
        // Windows argv quoting, including trailing backslashes.
        var b = new StringBuilder("\""); int slashes = 0;
        foreach (char c in s) {
            if (c == '\\') { slashes++; continue; }
            if (c == '"') b.Append('\\',slashes*2+1);
            else b.Append('\\',slashes);
            b.Append(c); slashes = 0;
        }
        b.Append('\\',slashes*2); b.Append('"'); return b.ToString();
    }
    static string PSQuote(string s) { return "'" + s.Replace("'","''") + "'"; }
    void Run(string exe, params string[] args) {
        var quoted = Array.ConvertAll(args,Quote);
        var info = new ProcessStartInfo(exe,string.Join(" ",quoted)) {
            UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardOutput = true, RedirectStandardError = true
        };
        // Do not let an unrelated Python/pip environment alter these installs.
        foreach (var key in new[] {"PYTHONPATH","PYTHONHOME","PIP_INDEX_URL","PIP_EXTRA_INDEX_URL","PIP_TARGET","PIP_PREFIX","PIP_USER","PIP_FIND_LINKS","PIP_TRUSTED_HOST","PYTHON_MANAGER_SOURCE_URL"})
            info.EnvironmentVariables.Remove(key);
        info.EnvironmentVariables["PIP_CONFIG_FILE"] = "NUL";
        using (var process = new Process { StartInfo = info }) {
            process.OutputDataReceived += delegate(object sender, DataReceivedEventArgs e) { if(e.Data != null) Log(e.Data); };
            process.ErrorDataReceived += delegate(object sender, DataReceivedEventArgs e) { if(e.Data != null) Log(e.Data); };
            if (!process.Start()) throw new Exception("Failed to start " + exe);
            process.BeginOutputReadLine(); process.BeginErrorReadLine(); process.WaitForExit();
            if (process.ExitCode != 0) throw new Exception(Path.GetFileName(exe) + " failed (exit " + process.ExitCode + "). See log.");
        }
    }
    void PS(string script) {
        Run(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.System),@"WindowsPowerShell\v1.0\powershell.exe"),
            "-NoProfile","-NonInteractive","-EncodedCommand",Convert.ToBase64String(Encoding.Unicode.GetBytes("$ErrorActionPreference='Stop'; " + script)));
    }
    static void Extract(string resource,string path) {
        using (var input = AssemblySelf.GetManifestResourceStream(resource)) {
            if (input == null) throw new Exception("Missing installer resource " + resource);
            using (var output = File.Create(path)) input.CopyTo(output);
        }
    }
    void Execute(bool py,bool cu,bool dm,bool vs) {
        string temp = Path.Combine(Path.GetTempPath(),"RynthVSetup-"+Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(temp);
        try {
            Log("Registering RynthV MSIX. Windows verifies the package signature.");
            string msix = Path.Combine(temp,"RynthV.msix"); Extract("RynthV.msix",msix);
            PS("Add-AppxPackage -Path " + PSQuote(msix));
            if (py || dm) {
                Directory.CreateDirectory(root);
                string manager = Manager(temp);
                if (py) Runtime(manager,"3.14","python314");
                if (cu) Backend("python314","cuda","torch==2.10.0+cu128","https://download.pytorch.org/whl/cu128");
                if (dm) {
                    Runtime(manager,"3.12","python312");
                    Backend("python312","directml","torch-directml==0.2.5.dev240914","https://pypi.org/simple");
                }
            }
            if (vs) InstallVst(temp);
        } finally { try { Directory.Delete(temp,true); } catch (IOException) {} catch (UnauthorizedAccessException) {} }
    }
    string Manager(string temp) {
        string aliases = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),@"Microsoft\WindowsApps");
        foreach (string family in new[] {"PythonSoftwareFoundation.PythonManager_3847v3x7pw1km","PythonSoftwareFoundation.PythonManager_qbz5n2kfra8p0"}) {
            string exe = Path.Combine(aliases,family,"pymanager.exe");
            if (File.Exists(exe)) return exe;
        }
        Log("Downloading Python Install Manager from python.org...");
        string path = Path.Combine(temp,"python-manager.msix");
        ServicePointManager.SecurityProtocol = SecurityProtocolType.Tls12;
        using (var client = new WebClient()) client.DownloadFile(managerUrl,path);
        using (var sha = SHA256.Create())
        using (var file = File.OpenRead(path)) {
            string hash = BitConverter.ToString(sha.ComputeHash(file)).Replace("-","");
            if (!string.Equals(hash,managerSha,StringComparison.OrdinalIgnoreCase)) throw new Exception("Python manager SHA-256 mismatch");
        }
        PS("Add-AppxPackage -Path " + PSQuote(path));
        string selected = Path.Combine(aliases,"PythonSoftwareFoundation.PythonManager_3847v3x7pw1km","pymanager.exe");
        if (!File.Exists(selected)) throw new Exception("Python manager execution alias is unavailable; enable it in Windows App execution aliases.");
        return selected;
    }
    void Runtime(string manager,string version,string folder) {
        string target = Path.Combine(root,folder);
        string exe = Path.Combine(target,"python.exe");
        if (!File.Exists(exe)) {
            Log("Installing isolated Python " + version + " from the official Python catalog...");
            Run(manager,"install","--target="+target,version+"-64");
        }
        Run(exe,"-E","-c","import sys,struct; assert sys.version_info[:2] == ("+version.Replace(".",",")+") and struct.calcsize('P') == 8");
    }
    void Backend(string folder,string backend,string package,string index) {
        string exe = Path.Combine(root,folder,"python.exe");
        string env = Path.Combine(root,backend);
        string pythonExe = Path.Combine(env,"Scripts","python.exe");
        if (!File.Exists(pythonExe)) Run(exe,"-E","-m","venv",env);
        Log("Downloading " + backend + " packages from " + index + "...");
        // device.py uses NumPy to serialize float32 results. Neither wheel's
        // dependency list guarantees NumPy, so explicitly install it.
        Run(pythonExe,"-E","-m","pip","--isolated","install","--disable-pip-version-check","--only-binary=:all:","--index-url",index,package);
        Run(pythonExe,"-E","-m","pip","--isolated","install","--disable-pip-version-check","--only-binary=:all:","--index-url","https://pypi.org/simple",backend == "directml" ? "numpy==1.26.4" : "numpy");
        Run(pythonExe,"-E","-m","pip","--isolated","check");
        string check = backend == "cuda"
            ? "import torch,numpy; assert torch.version.cuda is not None; print(torch.__version__, 'CUDA available:', torch.cuda.is_available()); d=torch.device('cuda') if torch.cuda.is_available() else None; print((torch.ones((2,2),device=d) @ torch.ones((2,2),device=d)).cpu().numpy()) if d else print('WARNING: CUDA unavailable; CPU fallback remains enabled')"
            : "import torch,numpy,torch_directml; d=torch_directml.device(); print(torch.__version__, (torch.ones((2,2),device=d) @ torch.ones((2,2),device=d)).cpu().numpy())";
        Run(pythonExe,"-E","-c",check);
    }
    void InstallVst(string temp) {
        // Steinberg's per-user VST3 location, no elevation or DAW DLL overwrite.
        string dest = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),@"Programs\Common\VST3");
        string archive = Path.Combine(temp,"plugin.zip"); Extract("RynthV.vst3.zip",archive);
        string staging = Path.Combine(temp,"plugin"); ZipFile.ExtractToDirectory(archive,staging);
        string source = Path.Combine(staging,"RynthV.vst3");
        if (!Directory.Exists(source)) throw new Exception("Missing VST3 bundle");
        Directory.CreateDirectory(dest);
        string target = Path.Combine(dest,"RynthV.vst3");
        if (Directory.Exists(target)) throw new Exception("Existing VST3 bundle found. Close DAWs and remove the old RynthV.vst3 before upgrading.");
        // Stage on the destination volume, then rename atomically. A failed
        // copy never leaves a half-installed VST3 visible to a scanner.
        string pending = Path.Combine(dest,"RynthV-install-"+Guid.NewGuid().ToString("N"));
        try { CopyDirectory(source,pending); Directory.Move(pending,target); }
        finally { if (Directory.Exists(pending)) Directory.Delete(pending,true); }
        Log("VST3 installed at " + target + ". Rescan plug-ins in your DAW.");
    }
    static void CopyDirectory(string source,string target) {
        Directory.CreateDirectory(target);
        foreach (string file in Directory.GetFiles(source)) File.Copy(file,Path.Combine(target,Path.GetFileName(file)));
        foreach (string dir in Directory.GetDirectories(source)) CopyDirectory(dir,Path.Combine(target,Path.GetFileName(dir)));
    }
}
