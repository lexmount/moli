use super::*;

#[test]
fn borrowed_gradient_methods_preserve_stops_and_assigned_style_identity() {
    let mut vm = new_storage_page_task_executor_test_vm("https://gradient-native-proxy.test/");
    vm.eval("globalThis.context=new OffscreenCanvas(4,4).getContext('2d');globalThis.gradient=context.createLinearGradient(0,0,4,0);").unwrap();
    assert_eq!(vm.eval("CanvasGradient.prototype.addColorStop.call(gradient,0,'blue');context.fillStyle=gradient;context.fillRect(0,0,4,4);context.fillStyle===gradient&&Array.from(context.getImageData(1,1,1,1).data).join()==='0,0,255,255'").unwrap(),"true");
    assert_eq!(vm.eval("context.reset();context.globalAlpha=0.5;context.strokeStyle=gradient;context.lineWidth=2;OffscreenCanvasRenderingContext2D.prototype.strokeRect.call(context,0,0,4,4);Array.from(context.getImageData(0,0,1,1).data).join()==='0,0,255,128'").unwrap(),"true");
    assert_eq!(vm.eval("context.clearRect(0,0,4,4);context.globalAlpha=1;context.fillStyle='red';context.strokeStyle=gradient;OffscreenCanvasRenderingContext2D.prototype.strokeText.call(context,'MM',0,4);const textPixels=context.getImageData(0,0,4,4).data;let painted=false;for(let i=0;i<textPixels.length;i+=4){if(textPixels[i+3]){painted=true;if(textPixels[i]!==0||textPixels[i+1]!==0||textPixels[i+2]!==255)throw Error('stroke paint');}}painted").unwrap(),"true");
}
