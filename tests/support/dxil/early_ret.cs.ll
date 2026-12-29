; return_wave.cs.hlsl with a direct return instead of jumping to block 29.
; Assemble with Microsoft IDxcAssembler::AssembleToContainer and validate with dxv.
target datalayout = "e-m:e-p:32:32-i1:32-i8:32-i16:32-i32:32-i64:64-f16:32-f32:32-f64:64-n8:16:32:64"
target triple = "dxil-ms-dx"

%dx.types.Handle = type { i8* }
%dx.types.ResRet.i32 = type { i32, i32, i32, i32, i32 }
%"class.StructuredBuffer<unsigned int>" = type { i32 }
%"class.RWStructuredBuffer<unsigned int>" = type { i32 }

define void @main() {
  %1 = call %dx.types.Handle @dx.op.createHandle(i32 57, i8 1, i32 0, i32 0, i1 false)
  %2 = call %dx.types.Handle @dx.op.createHandle(i32 57, i8 0, i32 0, i32 0, i1 false)
  %3 = call i32 @dx.op.flattenedThreadIdInGroup.i32(i32 96)
  %4 = call %dx.types.ResRet.i32 @dx.op.bufferLoad.i32(i32 68, %dx.types.Handle %2, i32 %3, i32 0)
  %5 = extractvalue %dx.types.ResRet.i32 %4, 0
  call void @dx.op.bufferStore.i32(i32 69, %dx.types.Handle %1, i32 %3, i32 0, i32 %5, i32 undef, i32 undef, i32 undef, i8 1)
  %6 = icmp ult i32 %5, 5
  br i1 %6, label %29, label %7

  br label %8

  %9 = phi i32 [ %23, %22 ], [ 0, %7 ]
  %10 = phi i32 [ %24, %22 ], [ 0, %7 ]
  %11 = add nuw nsw i32 %10, 7
  %12 = icmp eq i32 %5, %11
  br i1 %12, label %13, label %15

  %14 = add i32 %10, %9
  call void @dx.op.bufferStore.i32(i32 69, %dx.types.Handle %1, i32 %3, i32 0, i32 %14, i32 undef, i32 undef, i32 undef, i8 1)
  ret void

  %16 = add i32 %10, %5
  %17 = urem i32 %16, 3
  %18 = icmp eq i32 %17, 2
  br i1 %18, label %22, label %19

  %20 = call i32 @dx.op.waveActiveOp.i32(i32 119, i32 %5, i8 0, i8 1)
  %21 = add i32 %20, %9
  br label %22

  %23 = phi i32 [ %9, %15 ], [ %21, %19 ]
  %24 = add nuw nsw i32 %10, 1
  %25 = icmp ult i32 %24, 4
  br i1 %25, label %8, label %26, !llvm.loop !13

  %27 = call i32 @dx.op.waveAllOp(i32 135, i1 true)
  %28 = add i32 %27, %23
  call void @dx.op.bufferStore.i32(i32 69, %dx.types.Handle %1, i32 %3, i32 0, i32 %28, i32 undef, i32 undef, i32 undef, i8 1)
  br label %29

  ret void
}

declare i32 @dx.op.flattenedThreadIdInGroup.i32(i32) #0

declare i32 @dx.op.waveActiveOp.i32(i32, i32, i8, i8) #1

declare i32 @dx.op.waveAllOp(i32, i1) #1

declare %dx.types.Handle @dx.op.createHandle(i32, i8, i32, i32, i1) #2

declare void @dx.op.bufferStore.i32(i32, %dx.types.Handle, i32, i32, i32, i32, i32, i32, i8) #1

declare %dx.types.ResRet.i32 @dx.op.bufferLoad.i32(i32, %dx.types.Handle, i32, i32) #2

attributes #0 = { nounwind readnone }
attributes #1 = { nounwind }
attributes #2 = { nounwind readonly }

!llvm.ident = !{!0}
!dx.version = !{!1}
!dx.valver = !{!2}
!dx.shaderModel = !{!3}
!dx.resources = !{!4}
!dx.entryPoints = !{!10}

!0 = !{!"dxcoob 1.10.2611.19 (b6a4228f9)"}
!1 = !{i32 1, i32 0}
!2 = !{i32 1, i32 10}
!3 = !{!"cs", i32 6, i32 0}
!4 = !{!5, !8, null, null}
!5 = !{!6}
!6 = !{i32 0, %"class.StructuredBuffer<unsigned int>"* undef, !"", i32 0, i32 0, i32 1, i32 12, i32 0, !7}
!7 = !{i32 1, i32 4}
!8 = !{!9}
!9 = !{i32 0, %"class.RWStructuredBuffer<unsigned int>"* undef, !"", i32 0, i32 0, i32 1, i32 12, i1 false, i1 false, i1 false, !7}
!10 = !{void ()* @main, !"main", null, !4, !11}
!11 = !{i32 0, i64 524304, i32 4, !12}
!12 = !{i32 8, i32 1, i32 1}
!13 = distinct !{!13, !14}
!14 = !{!"llvm.loop.unroll.disable"}
