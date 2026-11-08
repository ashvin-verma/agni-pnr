// Rename liberty cells to the $_GATE_ types the agni-pnr netlist parser expects.
module AGNI_NOT(input A, output Y); \$_NOT_ g(.A(A),.Y(Y)); endmodule
module AGNI_AND(input A, B, output Y); \$_AND_ g(.A(A),.B(B),.Y(Y)); endmodule
module AGNI_NAND(input A, B, output Y); \$_NAND_ g(.A(A),.B(B),.Y(Y)); endmodule
module AGNI_OR(input A, B, output Y); \$_OR_ g(.A(A),.B(B),.Y(Y)); endmodule
module AGNI_NOR(input A, B, output Y); \$_NOR_ g(.A(A),.B(B),.Y(Y)); endmodule
module AGNI_XOR(input A, B, output Y); \$_XOR_ g(.A(A),.B(B),.Y(Y)); endmodule
module AGNI_MUX(input A, B, S, output Y); \$_MUX_ g(.A(A),.B(B),.S(S),.Y(Y)); endmodule
module AGNI_DFF(input C, D, output Q); \$_DFF_P_ g(.C(C),.D(D),.Q(Q)); endmodule
module AGNI_BUF(input A, output Y); assign Y = A; endmodule
module AGNI_XNOR(input A, B, output Y); \$_XNOR_ g(.A(A),.B(B),.Y(Y)); endmodule
module AGNI_ANDNOT(input A, B, output Y); \$_ANDNOT_ g(.A(A),.B(B),.Y(Y)); endmodule
module AGNI_ORNOT(input A, B, output Y); \$_ORNOT_ g(.A(A),.B(B),.Y(Y)); endmodule
module AGNI_AOI3(input A, B, C, output Y); \$_AOI3_ g(.A(A),.B(B),.C(C),.Y(Y)); endmodule
module AGNI_OAI3(input A, B, C, output Y); \$_OAI3_ g(.A(A),.B(B),.C(C),.Y(Y)); endmodule
module AGNI_AOI4(input A, B, C, D, output Y); \$_AOI4_ g(.A(A),.B(B),.C(C),.D(D),.Y(Y)); endmodule
module AGNI_OAI4(input A, B, C, D, output Y); \$_OAI4_ g(.A(A),.B(B),.C(C),.D(D),.Y(Y)); endmodule
