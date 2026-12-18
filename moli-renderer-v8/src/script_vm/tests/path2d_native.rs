use super::*;

#[test]
fn path2d_native_geometry_copy_add_path_and_drawing_across_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://path2d-native.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    let source = format!(
        r#"(() => {{
            const probe = {};
            const realms = [globalThis, document.getElementById('child').contentWindow];
            const checks = [];
            for(let owner=0;owner<2;owner++) for(let callee=0;callee<2;callee++)
                for(const kind of ['element','offscreen'])
                    checks.push(...probe(realms[owner],realms[callee],kind,`window-${{owner}}-${{callee}}-${{kind}}`));
            globalThis.__path2dChecks = checks;
            return checks.length;
        }})()"#,
        include_str!("path2d_native.js"),
    );
    assert_eq!(vm.eval(&source).unwrap(), "1440");
    assert_eq!(
        vm.eval("JSON.stringify(__path2dChecks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn path2d_borrowed_methods_share_state_and_reject_author_wrappers() {
    let mut vm = new_storage_page_task_executor_test_vm("https://path2d-proxy.test/");
    vm.eval(
        r#"globalThis.path = new Path2D(); path.rect(10,10,20,20);
        globalThis.ctx = new OffscreenCanvas(96,96).getContext('2d');"#,
    )
    .unwrap();
    assert_eq!(
        vm.eval(r#"(() => {
            const p = new Path2D(path);
            Path2D.prototype.addPath.call(path, path, {e:40});
            const fill = OffscreenCanvasRenderingContext2D.prototype.fill;
            fill.call(ctx,path);
            if(ctx.getImageData(20,20,1,1).data[3] !== 255 || ctx.getImageData(60,20,1,1).data[3] !== 255)
                throw Error('native identity/state');
            ctx.clearRect(0,0,96,96); fill.call(ctx,p);
            if(ctx.getImageData(60,20,1,1).data[3] !== 0) throw Error('copy independence');
            let reads=0;
            const bad=new Proxy(path, {get(){reads++;throw Error('trap');}});
            for(const run of [() => Path2D.prototype.addPath.call(path,bad,{get a(){reads++;return 1;}}),
                () => Path2D.prototype.rect.call(bad, {valueOf(){reads++;return 1;}}, 1,2,3),
                () => fill.call(new Proxy(ctx,{}),p)]) {
                let rejected=false; try {run();} catch(e) {rejected=e instanceof TypeError;}
                if(!rejected) throw Error('author proxy accepted');
            }
            if(reads!==0) throw Error('brand failure ran author code');
            return true;
        })()"#).unwrap(),
        "true"
    );
}
