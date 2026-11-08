// 4-bit counter with enable (no reset; power-up state is 0 in the gate-level
// and MCHPRS sims) — exercises $_DFFE_PP_.
module counter4e(
    input clk,
    input en,
    output reg [3:0] q
);
    always @(posedge clk)
        if (en)
            q <= q + 4'd1;
endmodule
